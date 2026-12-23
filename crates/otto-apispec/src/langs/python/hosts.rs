//! The host a route is bound to.

use super::interp::Py;
use super::paths::{self, Dialect};
use crate::langs::script::graph::Flat;
use crate::langs::script::value::Val;

impl Py {
    /// The hosts a route answers on; a single None for one that answers on any.
    pub fn hosts_of(&self, flat: &Flat, framework: &str) -> Vec<Option<String>> {
        let keys: &[&str] = match framework {
            "flask" | "flask-restful" | "flask-restx" | "flask-smorest" | "apiflask" => {
                &["host", "subdomain"]
            }
            "sanic" | "starlette" | "fastapi" | "tornado" => &["host"],
            _ => return vec![None],
        };
        // The nearest one counts: the route, what it is mounted with, its router.
        let route = flat.route.options.iter().cloned();
        let mounts = flat.mounts.iter().rev().filter_map(|m| m.options.clone());
        let routers = flat
            .chain
            .iter()
            .rev()
            .filter_map(|r| r.data.borrow().options.clone());
        for given in route.chain(mounts).chain(routers) {
            for key in keys {
                let Some(val) = given
                    .entry(key)
                    .filter(|v| !v.is_nothing() && !matches!(v, Val::Null))
                else {
                    continue;
                };
                let names: Vec<String> = val.items().iter().filter_map(Val::as_str).collect();
                let hosts: Vec<Option<String>> = names
                    .iter()
                    .filter(|n| !n.is_empty())
                    .map(|name| self.host_text(flat, framework, key, name))
                    .collect();
                if !hosts.is_empty() {
                    return hosts;
                }
            }
        }
        vec![None]
    }

    fn host_text(&self, flat: &Flat, framework: &str, key: &str, name: &str) -> Option<String> {
        if framework == "tornado" {
            return tornado_host(name);
        }
        let dialect = match framework {
            "starlette" | "fastapi" => Dialect::Braces,
            "sanic" => Dialect::Sanic,
            _ => Dialect::Angle,
        };
        let form = paths::forms(dialect, name, &[]).ok()?.pop()?;
        if key == "host" {
            return Some(form.path);
        }
        // A subdomain stands in front of the name the server is given.
        let server = flat
            .root
            .prop("config")
            .and_then(|c| c.entry("SERVER_NAME"))
            .and_then(|s| s.as_str())
            .unwrap_or_else(|| "{server_name}".to_owned());
        Some(format!("{}.{server}", form.path))
    }
}

/// Tornado takes a regular expression; None for one that takes any host.
fn tornado_host(regex: &str) -> Option<String> {
    let core = regex.trim_start_matches('^').trim_end_matches('$');
    if matches!(core, ".*" | "(.*)" | ".+" | "") {
        return None;
    }
    let plain = core.replace("\\.", ".").replace("\\-", "-");
    let is_plain = plain
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '.' | '-' | '_' | ':'));
    Some(if is_plain { plain } else { core.to_owned() })
}

#[cfg(test)]
mod tests {
    use super::tornado_host;

    #[test]
    fn a_host_written_as_a_regular_expression() {
        assert_eq!(
            tornado_host(r"lathe\.example"),
            Some("lathe.example".to_owned())
        );
        assert_eq!(tornado_host(".*"), None);
        assert_eq!(
            tornado_host(r"(a|b)\.example"),
            Some(r"(a|b)\.example".to_owned())
        );
    }
}
