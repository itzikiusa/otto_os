//! Libraries that answer requests by themselves once they are put in an
//! application: a GraphQL server, a page of numbers, a proxy.

use crate::langs::script::value::Val;

/// What a library adds where it is put in.
pub(super) enum Served {
    /// Routes with their methods, and the path when none is given.
    Routes(&'static [&'static str], String),
    /// Addresses the library decides on; the text says so.
    Below(&'static str),
}

/// What a value given to use() answers, when it comes from such a library.
/// `whole` says that use() had no path.
pub(super) fn served(val: &Val, whole: bool) -> Option<Served> {
    let (pkg, name) = val.origin()?;
    let args: &[Val] = val.as_call().map(|(_, args, _)| args).unwrap_or(&[]);
    let options = args.last();
    let own = |key: &str| options.and_then(|o| o.entry(key)).and_then(|p| p.as_str());
    let last = name.rsplit('.').next().unwrap_or(&name);
    let both: &[&str] = &["GET", "POST"];
    // A path of its own only counts where use() has none.
    let at = |key: &str, usual: &str| {
        let path = own(key).unwrap_or_else(|| usual.to_owned());
        if whole {
            path
        } else {
            String::new()
        }
    };
    let graphql = matches!(
        pkg,
        "@apollo/server/express4"
            | "@as-integrations/express4"
            | "@as-integrations/express5"
            | "express-graphql"
    ) || pkg.starts_with("graphql-http/lib/use/");
    if graphql && !whole && val.as_call().is_some() {
        return Some(Served::Routes(both, String::new()));
    }
    Some(match pkg {
        "graphql-yoga" if name.contains("createYoga") => {
            Served::Routes(both, at("graphqlEndpoint", "/graphql"))
        }
        "apollo-server-express" if val.words().ends_with("getMiddleware") => {
            Served::Routes(both, at("path", "/graphql"))
        }
        "express-prom-bundle"
            if !matches!(
                options.and_then(|o| o.entry("autoregister")),
                Some(Val::Bool(false))
            ) =>
        {
            Served::Routes(
                &["GET"],
                own("metricsPath").unwrap_or_else(|| "/metrics".to_owned()),
            )
        }
        "express-status-monitor" => Served::Routes(
            &["GET"],
            own("path").unwrap_or_else(|| "/status".to_owned()),
        ),
        "http-proxy-middleware" | "express-http-proxy" => {
            Served::Below("Requests are passed on to another server here.")
        }
        "@trpc/server/adapters/express" if last == "createExpressMiddleware" => {
            Served::Below("The procedures of a tRPC router are answered here.")
        }
        "better-auth/node" | "better-auth" if last == "toNodeHandler" => {
            Served::Below("The routes of better-auth are answered here.")
        }
        _ => return None,
    })
}
