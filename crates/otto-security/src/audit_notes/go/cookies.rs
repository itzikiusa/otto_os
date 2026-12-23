//! Cookies that lose nothing without a flag: removed ones, fixed texts, page settings and form
//! tokens that scripts must read.

use super::super::{Sources, REMOVED_COOKIE};
use super::{arguments, code_only, statement, Function};

const FIXED_COOKIE: &str =
    "The cookie holds a fixed text from the source, so reading it tells nobody anything.";
const PAGE_SETTING: &str =
    "The cookie keeps a setting of the page, such as its language or colours. It lets nobody in.";
const FORM_TOKEN: &str =
    "The cookie holds a form token that scripts of the page must read to send it back, and it sets Secure.";
const COOKIE_FLAGS: &str =
    "The cookie sets Secure and HttpOnly. Browsers treat a cookie without SameSite as Lax.";

/// Why the cookie set at this line needs none of the flags `rule` misses.
pub(super) fn note(
    src: &mut Sources<'_>,
    path: &str,
    line: u64,
    rule: &str,
) -> Option<&'static str> {
    let lines: Vec<String> = src
        .lines(path)
        .iter()
        .skip((line as usize).saturating_sub(1))
        .take(20)
        .cloned()
        .collect();
    let code = code_only(&lines.join("\n"));
    let code: Vec<String> = code.split('\n').map(str::to_owned).collect();
    let literal = statement(&code, 0);
    if !literal.contains("http.Cookie{") {
        let function = Function::around(src, path, line)?;
        return is_removed_later(&function, &literal).then_some(REMOVED_COOKIE);
    }
    // The texts are needed here, without the comments behind them.
    let packed: String = lines
        .iter()
        .take(literal.lines().count())
        .map(|l| l.split(" //").next().unwrap_or(""))
        .flat_map(str::chars)
        .filter(|c| !c.is_whitespace())
        .collect();
    let field = |name: &str| packed.split_once(&format!("{name}:")).map(|(_, v)| v);
    let value = field("Value");
    let ends = field("MaxAge").is_some_and(|v| v.starts_with('-'))
        || packed.contains("time.Unix(0,0)")
        || packed.contains("time.Unix(1,0)");
    if ends && value.is_none_or(|v| v.starts_with("\"\"")) {
        return Some(REMOVED_COOKIE);
    }
    // `http.SetCookie(w, &http.Cookie{Name: "session", Path: "/"})` empties the cookie. One that is
    // kept or returned may get its value elsewhere.
    if value.is_none() && field("Name").is_some() && packed.starts_with("http.SetCookie(") {
        return Some(REMOVED_COOKIE);
    }
    let is_on = |flag: &str| field(flag).is_some_and(|v| !v.starts_with("false"));
    if rule == "G124"
        && is_on("Secure")
        && is_on("HttpOnly")
        && !packed.contains("SameSiteNoneMode")
    {
        return Some(COOKIE_FLAGS);
    }
    if value.is_some_and(is_fixed_text) {
        return Some(FIXED_COOKIE);
    }
    let name = field("Name").and_then(|v| v.split(',').next());
    let name = name.unwrap_or("").to_ascii_lowercase();
    let has = |words: &[&str]| words.iter().any(|word| name.contains(word));
    if has(&["csrf", "xsrf"]) {
        return (rule != "cookie-missing-secure" && is_on("Secure")).then_some(FORM_TOKEN);
    }
    let setting = has(&["lang", "locale", "theme", "timezone", "darkmode", "sidebar"])
        && !has(&["token", "session", "auth", "user"]);
    setting.then_some(PAGE_SETTING)
}

/// `"true"` and nothing added to it.
fn is_fixed_text(value: &str) -> bool {
    value
        .strip_prefix('"')
        .and_then(|rest| rest.split_once('"'))
        .is_some_and(|(_, after)| after.starts_with([',', '}']))
}

/// `cookie.MaxAge = -1` and no other age in the function, or a copy whose value is emptied.
fn is_removed_later(function: &Function, statement: &str) -> bool {
    if let Some((left, _)) = statement.split_once(":= *") {
        let emptied = format!("{}.Value = \"\"", left.trim());
        return function.code[function.at..]
            .iter()
            .any(|l| l.trim() == emptied);
    }
    let sent = arguments(statement, "SetCookie(").and_then(|args| args.last().copied());
    let made = || statement.split_once(":=").map(|(left, _)| left.trim());
    let Some(cookie) = sent.or_else(made) else {
        return false;
    };
    let ended = format!("{}.MaxAge = ", cookie.trim_start_matches('&'));
    let mut ages = function
        .code
        .iter()
        .filter_map(|l| l.trim().strip_prefix(ended.as_str()))
        .peekable();
    ages.peek().is_some() && ages.all(|age| age.starts_with('-'))
}
