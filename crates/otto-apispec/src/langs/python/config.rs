//! The configuration of a Flask application, as the methods of flask.Config
//! fill it.

use crate::langs::script::dir_of;
use crate::langs::script::value::{MapVal, Val};

use super::interp::{Given, Py};

fn is_setting(name: &str) -> bool {
    !name.starts_with('%')
        && name.chars().any(char::is_alphabetic)
        && !name.chars().any(char::is_lowercase)
}

impl Py {
    /// The names in capitals of a class, an object or a module.
    fn settings_in(&self, val: &Val) -> Vec<(String, Val)> {
        let mut out: Vec<(String, Val)> = Vec::new();
        match val {
            Val::Class(class) => {
                // The class itself goes last, so that its values win.
                for owner in class.line_up().iter().rev() {
                    out.extend(owner.statics.borrow().iter().cloned());
                }
            }
            Val::Inst(inst) => {
                out = self.settings_in(&Val::Class(std::rc::Rc::clone(&inst.class)));
                out.extend(inst.props.borrow().iter().cloned());
            }
            Val::Module(id) => {
                let module = self.module_at(*id);
                self.load(&module.rel);
                out.extend(
                    module
                        .scope
                        .vars
                        .borrow()
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone())),
                );
                out.sort_by(|a, b| a.0.cmp(&b.0));
            }
            Val::Map(_) => out = val.entries(),
            Val::Str(name) => {
                if let Some(found) = self.dotted(name).filter(|f| !matches!(f, Val::Str(_))) {
                    return self.settings_in(&found);
                }
            }
            _ => {}
        }
        out.retain(|(name, _)| is_setting(name));
        out
    }

    /// config.from_object(Config), config.from_mapping(...), from_pyfile("x.py")
    pub fn config_call(
        &self,
        map: &MapVal,
        name: &str,
        given: &Given,
        rel: Option<&str>,
    ) -> Option<Val> {
        let first = given.args.first();
        let sets = match name {
            "from_object" => match first.or_else(|| given.named.first().map(|(_, v)| v))? {
                Val::OneOf(all) => {
                    // One of several; what they agree on is sure.
                    let each: Vec<_> = all.iter().map(|v| self.settings_in(v)).collect();
                    let mut out: Vec<(String, Val)> = Vec::new();
                    for (key, val) in each.iter().flatten() {
                        match out.iter_mut().find(|(k, _)| k == key) {
                            Some(slot) => slot.1 = Val::one_of(vec![slot.1.clone(), val.clone()]),
                            None => out.push((key.clone(), val.clone())),
                        }
                    }
                    out
                }
                one => self.settings_in(one),
            },
            "from_mapping" => {
                let mut out = first.map(|f| self.settings_in(f)).unwrap_or_default();
                out.extend(given.named.iter().filter(|(k, _)| is_setting(k)).cloned());
                out
            }
            "from_pyfile" => {
                let file = first?.as_str()?;
                let near = rel.map(|r| format!("{}/{file}", dir_of(r)));
                let places = [Some(file.clone()), near, Some(format!("instance/{file}"))];
                let found = places
                    .into_iter()
                    .flatten()
                    .filter_map(|p| crate::langs::script::clean_path(&p))
                    .find_map(|p| self.load(&p));
                found
                    .map(|m| self.settings_in(&Val::Module(m.id)))
                    .unwrap_or_default()
            }
            "from_file" | "from_json" | "from_envvar" | "from_prefixed_env" => Vec::new(),
            _ => return None,
        };
        for (key, val) in sets {
            map.set(&key, val);
        }
        Some(Val::Bool(true))
    }
}
