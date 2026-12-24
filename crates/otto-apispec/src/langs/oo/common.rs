//! Small things the readers of the frameworks share.

use serde_json::json;

use crate::langs::oo::eval::{CallIn, Frame, Val};
use crate::langs::oo::handler::Reading;
use crate::langs::oo::ir::{Tongue, Type};
use crate::langs::oo::routes::{handler_name, text, Login, Route, Web};
use crate::model::{Op, Place};
use crate::text::{literal_colons, to_openapi_path};

/// Names of the parameters of a path that writes them in braces.
pub(crate) fn path_names(path: &str) -> Vec<String> {
    let names = to_openapi_path(&literal_colons(path)).1;
    names
        .into_iter()
        .map(|n| n.trim_end_matches('?').to_owned())
        .collect()
}

/// The method a function such as `get` or `Post` registers.
pub(crate) fn verb(name: &str) -> Option<&'static str> {
    Some(match name.to_ascii_lowercase().as_str() {
        "get" => "GET",
        "post" => "POST",
        "put" => "PUT",
        "patch" => "PATCH",
        "delete" => "DELETE",
        "head" => "HEAD",
        "options" => "OPTIONS",
        "trace" => "TRACE",
        _ => return None,
    })
}

/// The method a value such as `HttpMethod.GET` stands for.
pub(crate) fn method_of(val: &Val) -> Option<String> {
    let word = val.word()?;
    let word = word.trim().to_ascii_uppercase();
    match word.as_str() {
        "ALL" | "ANY" | "*" => Some("ANY".to_owned()),
        "QUERY" | "CONNECT" => Some(word),
        w => match verb(w) {
            Some(known) => Some(known.to_owned()),
            None => own_method(val),
        },
    }
}

/// A method without a constant of its own: `HttpMethod.valueOf("PURGE")`,
/// `new HttpMethod("PURGE")`, or one only this library names, `Method.PURGE`.
fn own_method(val: &Val) -> Option<String> {
    let Val::Sym(s) = val else { return None };
    let owner = |v: &Option<Val>| matches!(v, Some(Val::Sym(r)) if r.name.ends_with("Method"));
    let made = s.is_call
        && s.args.len() == 1
        && matches!(s.args[0].1, Val::Str(_))
        && (s.name.ends_with("Method") || owner(&s.recv));
    if !made && (s.is_call || !owner(&s.recv)) {
        return None;
    }
    let word = val.word()?;
    let fits = word.len() > 2 && word.chars().all(|c| c.is_ascii_uppercase() || c == '-');
    fits.then_some(word)
}

/// The files of a folder, served below a path. What a file holds is not known.
pub(crate) fn files(w: &mut Web<'_>, spot: Spot<'_>, prefix: &str) {
    let op = w.op(spot.node, "GET", "", spot.frame, spot.line);
    files_of(w, spot.node, op, prefix);
}

/// The files that a pattern lets through: `/css/**`, `/themes/{*file}`, `/a*.js`,
/// or `/favicon.ico`, which is one file.
pub(crate) fn files_like(w: &mut Web<'_>, spot: Spot<'_>, pattern: &str) {
    let mut path = String::new();
    let mut wild = 0;
    for part in pattern.split_inclusive('*') {
        let Some(text) = part.strip_suffix('*') else {
            path.push_str(part);
            continue;
        };
        path.push_str(text);
        // `{*file}` has a name of its own, and `**` is one star.
        if text.ends_with('{') || (text.is_empty() && wild > 0) {
            continue;
        }
        wild += 1;
        path.push_str(&match wild {
            1 => "{path}".to_owned(),
            more => format!("{{path{more}}}"),
        });
    }
    let op = w.op(spot.node, "GET", "", spot.frame, spot.line);
    files_on(w, spot.node, op, path);
}

/// The same for a folder that a settings file names.
pub(crate) fn files_set(w: &mut Web<'_>, node: usize, (file, line): (&str, u32), prefix: &str) {
    let op = Op {
        method: "GET".to_owned(),
        file: file.to_owned(),
        line,
        framework: w.nodes[node].framework.to_owned(),
        ..Op::default()
    };
    files_of(w, node, op, prefix);
}

fn files_of(w: &mut Web<'_>, node: usize, op: Op, prefix: &str) {
    let path = format!("{}/{{path}}", prefix.trim_end_matches(['/', '*']));
    files_on(w, node, op, path);
}

fn files_on(w: &mut Web<'_>, node: usize, mut op: Op, path: String) {
    op.path = path;
    let mut route = route(op, &Val::Unknown);
    let schema = json!({"type": "string", "format": "binary"});
    route.reading.param(Place::Path, "path", text(), true);
    route.reading.reply(Some(200), Some("*/*"), Some(schema));
    w.route(node, route);
}

/// The path given to a route; one worked out at run time is reported.
pub(crate) fn path_arg(
    w: &mut Web<'_>,
    frame: &Frame,
    c: &CallIn<'_>,
    val: Option<&Val>,
) -> Option<String> {
    // `System.getenv("FEED_PATH") ?: "/feed"`: the one text that is known.
    let texts: Vec<String> = match val {
        Some(Val::Any(all)) => all
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    };
    match (val, texts.as_slice()) {
        (Some(Val::Str(s)), _) => Some(s.clone()),
        (_, [only]) => Some(only.clone()),
        _ => {
            let file = frame.file();
            w.need(
                &file,
                c.line,
                &format!("{}(...)", c.name),
                "The path of this route is worked out at run time.",
            );
            None
        }
    }
}

/// Whether the receiver is the library class of this name.
pub(crate) fn is_static(c: &CallIn<'_>, names: &[&str]) -> bool {
    match c.recv {
        Some(Val::Sym(s)) => !s.is_call && names.contains(&s.name.as_str()),
        Some(Val::Type(t)) => names.contains(&t.simple()),
        _ => false,
    }
}

/// The number of the host value of this kind, when `val` is one.
pub(crate) fn host_id(val: Option<&Val>, kind: &str) -> Option<usize> {
    match val {
        Some(Val::Host(k, id)) if *k == kind => Some(*id),
        _ => None,
    }
}

/// Every host value of a kind inside a value.
pub(crate) fn hosts_in(val: &Val, kind: &str) -> Vec<usize> {
    val.items()
        .iter()
        .filter_map(|v| host_id(Some(v), kind))
        .collect()
}

/// The type an argument names, as `Order.class` or `<Order>`.
pub(crate) fn type_arg(c: &CallIn<'_>) -> Option<Type> {
    c.given_type()
}

pub(crate) fn text_type() -> Type {
    Type::plain("String")
}

pub(crate) fn list_of_text() -> Type {
    Type::array(text_type())
}

/// Roles handed to a route; one that means everybody needs no login.
pub(crate) fn roles(vals: &[Val]) -> Option<Login> {
    let names: Vec<String> = vals.iter().filter_map(Val::word).collect();
    if vals.is_empty() {
        return None;
    }
    let open = names.iter().any(|n| {
        matches!(
            n.to_ascii_uppercase().replace('_', "").as_str(),
            "ANYONE" | "PUBLIC" | "OPEN" | "EVERYONE" | "UNAUTHENTICATED" | "ANONYMOUS" | "NONE"
        )
    });
    Some(if open {
        Login::Open
    } else {
        Login::Need(Vec::new())
    })
}

/// A route whose handler is named after its value.
pub(crate) fn route(op: Op, handler: &Val) -> Route {
    Route {
        op: Op {
            handler: handler_name(handler),
            ..op
        },
        ..Route::default()
    }
}

/// A filter's `/admin/*` also covers what is further below.
pub(crate) fn deep(pattern: &str) -> String {
    match pattern.strip_suffix('*') {
        Some(head) if head.is_empty() || head.ends_with('/') => format!("{head}**"),
        _ => pattern.to_owned(),
    }
}

/// A filter's `/admin/*` that covers all below, but not `/admin` itself.
pub(crate) fn inside(pattern: &str) -> String {
    match pattern.strip_suffix("/*") {
        Some(head) if !head.is_empty() => format!("{head}/*/**"),
        _ => deep(pattern),
    }
}

/// The path a regular expression stands for, when it is plain text with groups.
/// Groups without a name are called `param0`, `param1` and so on.
pub(crate) fn regex_path(pattern: &str) -> Option<String> {
    let chars: Vec<char> = pattern
        .trim_start_matches('^')
        .trim_end_matches('$')
        .chars()
        .collect();
    let mut out = String::new();
    let mut count = 0;
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '\\' => {
                let next = *chars.get(i + 1)?;
                if next.is_alphanumeric() {
                    return None;
                }
                out.push(next);
                i += 2;
            }
            '(' => {
                let mut depth = 0;
                let start = i;
                while i < chars.len() {
                    match chars[i] {
                        '\\' => i += 1,
                        '(' => depth += 1,
                        ')' => depth -= 1,
                        _ => {}
                    }
                    i += 1;
                    if depth == 0 {
                        break;
                    }
                }
                // Two groups side by side cannot be told apart in a template.
                if chars.get(i) == Some(&'(') {
                    return None;
                }
                let group: String = chars[start..i.min(chars.len())].iter().collect();
                let named = group
                    .strip_prefix("(?<")
                    .or_else(|| group.strip_prefix("(?P<"));
                match named.and_then(|g| g.split_once('>')) {
                    Some((name, _)) => out.push_str(&format!("{{{name}}}")),
                    None if group.starts_with("(?") => return None,
                    None => {
                        out.push_str(&format!("{{param{count}}}"));
                        count += 1;
                    }
                }
                if matches!(chars.get(i), Some('?' | '*' | '+')) {
                    return None;
                }
            }
            // Anything after the slash.
            '.' if matches!(chars.get(i + 1), Some('*' | '+')) && i + 2 == chars.len() => {
                out.push('*');
                i += 2;
            }
            '.' | '*' | '+' | '?' | '[' | '|' | '{' => return None,
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    out.starts_with('/').then_some(out)
}

/// The receiver of a handler's lambda; only Kotlin has one.
pub(crate) fn receiver(frame: &Frame, val: Val) -> Option<Val> {
    (frame.scope.unit.tongue == Tongue::Kotlin).then_some(val)
}

/// What a call is made on: its receiver, or the innermost one around it.
pub(crate) fn target(frame: &Frame, c: &CallIn<'_>) -> Option<(&'static str, usize)> {
    match c.recv {
        Some(Val::Host(kind, id)) => Some((*kind, *id)),
        Some(_) => None,
        None => frame.host(),
    }
}

/// Where a route is added.
#[derive(Clone, Copy)]
pub(crate) struct Spot<'a> {
    pub frame: &'a Frame,
    pub node: usize,
    pub line: u32,
}

/// Add a route whose handler was read.
pub(crate) fn register(
    w: &mut Web<'_>,
    spot: Spot<'_>,
    (method, path): (&str, &str),
    handler: &Val,
    reading: Reading,
    login: Option<Login>,
) {
    let mut route = route(
        w.op(spot.node, method, path, spot.frame, spot.line),
        handler,
    );
    route.reading = reading;
    route.login = login;
    w.route(spot.node, route);
}
