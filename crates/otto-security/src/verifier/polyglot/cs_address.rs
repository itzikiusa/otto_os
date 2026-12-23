//! C#: web addresses. Which of them stay on this site, and what a check or a helper proves.

use super::super::eval::{
    CWE_MASK_ALL_INJECTION, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SSRF, CWE_MASK_XPATHI,
    CWE_MASK_XSS, GUESSED,
};
use super::super::url_safety::{is_validator_name, ONE_SEGMENT, URL_CHECKED};
use super::*;

/// Types of the request that is being answered.
const ANSWERED_REQUESTS: &[&str] = &["HttpRequest", "HttpRequestBase", "HttpRequestWrapper"];

/// Beginnings of the types that stand for a request from outside.
const WEB_REQUESTS: &[&str] = &[
    "HttpRequest",
    "HttpListenerRequest",
    "IOwinRequest",
    "OwinRequest",
    "IHttpRequest",
    "IRequest",
    "APIGateway",
];

/// Input that is only the address this request was sent to.
fn is_own_address(value: &AbstractValue) -> bool {
    // Its host name is safe in markup too.
    let kinds = (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF) & !CWE_MASK_XSS;
    matches!(value, AbstractValue::Sanitized(m) if m & kinds == CWE_MASK_REDIRECT)
}

/// The value of `left + right` when `joined` lost the input that only a redirect or a request can
/// take safely. It still counts for a page or a query.
pub(super) fn keep_address(
    left: &AbstractValue,
    right: &AbstractValue,
    joined: AbstractValue,
) -> AbstractValue {
    let kinds = (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF) & !(CWE_MASK_XSS | CWE_MASK_SSRF);
    let address = [left, right]
        .into_iter()
        .find(|v| matches!(v, AbstractValue::Sanitized(m) if m & kinds == CWE_MASK_REDIRECT));
    match address {
        Some(address) if joined == AbstractValue::Unknown => address.clone(),
        _ => joined,
    }
}

/// Calls that take one part out of an address: `ParseQueryString(url)`,
/// `url.Substring(url.IndexOf("to=") + 3)`. `url.Substring(url.IndexOf("://"))` keeps the host.
/// `AddQueryString` puts something behind the address.
fn cuts_address(method: &str, raw_args: &[&str]) -> bool {
    let adds = ["Add", "Append"].iter().any(|w| method.starts_with(w));
    let cuts = ["Query", "Split", "Remove"]
        .iter()
        .any(|w| method.contains(w));
    (cuts && !adds)
        || raw_args
            .iter()
            .any(|a| a.contains("IndexOf(") && !a.contains("://"))
}

/// What a call nobody read makes of the address of this request.
pub(super) fn own_address_after_call(
    method: &str,
    values: &[&AbstractValue],
    raw_args: &[&str],
    another_object: bool,
) -> Option<AbstractValue> {
    let own = values.iter().find(|v| is_own_address(v))?;
    Some(if another_object {
        AbstractValue::Sanitized(GUESSED)
    } else if cuts_address(method, raw_args) {
        AbstractValue::Tainted
    } else {
        (*own).clone()
    })
}

/// `/find?`, `?id=`, `&id=`: text behind it is part of a query and cannot change the host.
pub(super) fn opens_query(text: &str) -> bool {
    let next = text.starts_with('&') && text.ends_with('=') && text.len() > 2;
    let first = text.rfind('?').is_some_and(|at| {
        let rest = &text[at + 1..];
        rest.is_empty() || rest.contains('=')
    });
    !text.contains(char::is_whitespace) && (next || first)
}

/// `NavigateURL`, `GetLoginUrl`: makes the address of a page of this site. A method named after the
/// address it gets (`GetReturnUrl`, `ResolveUrl`, `GetUrl`) may hand that one on.
fn makes_page_address(method: &str) -> bool {
    let lower = method.to_ascii_lowercase();
    let lower = lower.strip_suffix("async").unwrap_or(&lower);
    let Some(what) = ["url", "link"].iter().find_map(|w| lower.strip_suffix(w)) else {
        return false;
    };
    let page = ["get", "build", "create", "make", "generate"]
        .iter()
        .find_map(|verb| what.strip_prefix(verb))
        .unwrap_or(what);
    !page.is_empty()
        && ![
            "return", "redirect", "decode", "encode", "parse", "clean", "normal", "resolve",
            "absolute", "relative", "full", "ensure", "append", "add", "sanit", "replace",
            "remove", "trim", "convert", "format", "valid", "origin", "previous", "refer",
            "external", "target", "callback", "next", "continue", "base", "raw", "request",
        ]
        .iter()
        .any(|w| page.contains(w))
}

/// `LocalReturnPath.Normalize`, `ToLocalUrl`, `SanitizeRedirectUrl`: only addresses on this site come
/// back. The method or its static class has to say so in one name.
fn keeps_local_address(callee: &str) -> bool {
    let (owner, method) = callee.rsplit_once('.').unwrap_or(("", callee));
    let class = is_plain_ident(owner) && owner.starts_with(|c: char| c.is_ascii_uppercase());
    [method, if class { owner } else { "" }].iter().any(|name| {
        let name = name.to_ascii_lowercase();
        let has = |words: &[&str]| words.iter().any(|w| name.contains(w));
        let local = has(&["local"])
            && has(&["url", "uri", "path", "return", "redirect", "link"])
            && !has(&["localhost", "localiz", "localis", "locale", "storage"]);
        let cleaned =
            has(&["sanitiz", "sanitis", "safe", "clean"]) && has(&["returnurl", "redirect"]);
        (local || cleaned) && !has(&["unsafe", "nonlocal", "notlocal"])
    })
}

/// `Localization.GetString("Title", file, culture)`: the text belongs to the key. The rest only chooses
/// the language.
fn looks_up_text(callee: &str, args: &[AbstractValue]) -> bool {
    let lower = callee.to_ascii_lowercase();
    (lower.contains("localiz") || lower.contains("localis"))
        && args.first().is_some_and(|key| !key.is_any_tainted())
}

/// Blazor's `NavigationManager.Uri`, the address of the page that is open.
fn is_open_page(parts: &[&str]) -> bool {
    matches!(parts, [.., owner, "Uri"] if owner
        .trim_start_matches('_')
        .to_ascii_lowercase()
        .starts_with("nav"))
}

/// `MakeValidFileName`, `RemoveInvalidFileNameChars`, `SanitizePath`. `ValidateFileName` only looks.
fn cleans_file_name(method: &str) -> bool {
    let lower = method.to_ascii_lowercase().replace('_', "");
    let has = |words: &[&str]| words.iter().any(|w| lower.contains(w));
    let changes = ["remove", "replace", "strip"]
        .iter()
        .any(|w| lower.starts_with(w));
    let cleans = has(&["valid", "safe", "clean", "sanitiz", "sanitis"])
        && !has(&["validate", "unsafe", "isvalid", "issafe"])
        && (changes || !lower.contains("invalid"));
    let whole_path = has(&["sanitizepath", "sanitisepath", "sanitizefilepath"]);
    cleans && (whole_path || has(&["filename", "foldername", "dirname", "directoryname"]))
}

/// What the name of a method in another file says about the text it returns.
pub(super) fn named_result(
    callee: &str,
    method: &str,
    args: &[AbstractValue],
) -> Option<AbstractValue> {
    let given = args.iter().any(AbstractValue::is_any_tainted);
    // It can still hold markup or name a file.
    if given && keeps_local_address(callee) {
        return Some(AbstractValue::Sanitized(CWE_MASK_REDIRECT));
    }
    let fixed_start = args.first().is_some_and(AbstractValue::is_always_safe);
    let safe = if cleans_file_name(method) {
        CWE_MASK_PATH
    } else if method.contains("XPath") && fixed_start && given {
        // `CreateXPathExpression("//user[@id=$id]", new KeyValuePair<..>("id", id))`
        CWE_MASK_XPATHI
    } else if given && (makes_page_address(method) || looks_up_text(callee, args)) {
        0
    } else {
        return None;
    };
    Some(AbstractValue::Sanitized(GUESSED | safe))
}

/// `x` for `x.Replace(@"\", "/")`, which turns every separator into `/`; other text as it is.
pub(super) fn before_slashes(expr: &str) -> &str {
    let compact: String = expr.chars().filter(|c| !c.is_whitespace()).collect();
    let turns = [r#"(@"\","/")"#, r#"("\\","/")"#, r"('\\','/')"]
        .iter()
        .any(|args| compact.ends_with(&format!(".Replace{args}")));
    match expr.find(".Replace(") {
        Some(at)
            if turns && is_plain_ident(&expr[..at]) && !expr[at + 1..].contains(".Replace(") =>
        {
            &expr[..at]
        }
        _ => expr,
    }
}

impl<'a> PolyEvaluator<'a> {
    fn is_cs_answered_request(&self, name: &str) -> bool {
        name == "Request"
            || (matches!(name, "request" | "req")
                && ANSWERED_REQUESTS.contains(&self.cs_type(name))
                && self.cs_is_web())
    }

    /// Weaknesses the address this request was sent to cannot cause: a redirect to it stays on the
    /// site, and a host name holds no markup. 0 when `expr` is something else.
    fn cs_own_address(&self, expr: &str) -> u32 {
        let parts: Vec<&str> = expr
            .split('.')
            .map(|part| part.trim().trim_end_matches(['?', '!']))
            .collect();
        let Some(at) = parts.iter().position(|p| self.is_cs_answered_request(p)) else {
            return if is_open_page(&parts) {
                CWE_MASK_REDIRECT
            } else {
                0
            };
        };
        let rest = &parts[at + 1..];
        // As text, a query has nothing in front of its `?`.
        if matches!(
            rest,
            ["Url", "Query"] | ["QueryString", "Value" | "ToString"]
        ) {
            return CWE_MASK_REDIRECT;
        }
        let address = matches!(
            rest.first(),
            Some(
                &("Url" | "RawUrl" | "GetEncodedUrl" | "GetDisplayUrl" | "GetEncodedPathAndQuery")
            )
        );
        let part = rest.iter().any(|p| {
            ["Query", "Fragment", "Segments", "LocalPath"].contains(p)
                || (*p != "ToString()" && p.contains(['[', '(']))
        });
        let host = rest
            .iter()
            .any(|p| matches!(*p, "Host" | "DnsSafeHost" | "Authority" | "Scheme"));
        match (address && !part, host) {
            (false, _) => 0,
            (true, false) => CWE_MASK_REDIRECT,
            (true, true) => CWE_MASK_REDIRECT | CWE_MASK_XSS,
        }
    }

    /// `value`, read from the request by `expr`.
    pub(super) fn cs_request_value(&self, expr: &str, value: AbstractValue) -> AbstractValue {
        match self.cs_own_address(expr) {
            0 => value,
            mask => value.with_sanitized(mask),
        }
    }

    /// The same for a call on the request, such as `Request.Url.ToString()`.
    pub(super) fn cs_request_answer(
        &self,
        callee: &str,
        method: &str,
        args: &[AbstractValue],
        raw_args: &[&str],
    ) -> AbstractValue {
        // `Request.RawUrl.Replace("host", other)`
        let replaced = method == "Replace"
            && args
                .get(1)
                .is_some_and(|v| v.is_tainted_for(CWE_MASK_REDIRECT));
        if replaced || cuts_address(method, raw_args) {
            return AbstractValue::Tainted;
        }
        self.cs_request_value(callee, AbstractValue::Tainted)
    }

    /// `request.Path` where `request` is an object of this program that describes a call to another
    /// server: the path of that call, set by whoever made it.
    pub(super) fn cs_is_own_request_path(&self, expr: &str) -> bool {
        let mut parts = expr.split('.').map(str::trim);
        let (Some(owner), Some(member)) = (parts.next(), parts.next()) else {
            return false;
        };
        let ty = self.cs_type(owner);
        let asks = ["HttpRequestMessage", "HttpClient", "new Uri("]
            .iter()
            .any(|w| self.fn_text.contains(w));
        asks && member.split(['(', '[']).next() == Some("Path")
            && !matches!(ty, "" | "var" | "dynamic" | "object")
            && !WEB_REQUESTS.iter().any(|w| ty.starts_with(w))
    }

    /// Whether `left`, the program's own text, ends inside the query of an address:
    /// `url + "?" + x`, `url + (url.Contains("?") ? "&" : "?") + x`.
    pub(super) fn cs_left_opens_query(&self, left: Node<'a>) -> bool {
        let mut node = left;
        for _ in 0..MAX_POLY_GUARD_DEPTH {
            let last = match node.kind() {
                "binary_expression" => node.child_by_field_name("right").unwrap_or(node),
                _ => node,
            };
            let last_text = self.text(last);
            let opens = match last.kind() {
                "string_literal" | "verbatim_string_literal" => {
                    parse_poly_string(last_text).is_some_and(|t| opens_query(&t))
                }
                "parenthesized_expression" => {
                    last_text.contains(r#"? "&" : "?")"#) || last_text.contains(r#"? "?" : "&")"#)
                }
                _ => false,
            };
            if opens {
                return true;
            }
            let next = node.child_by_field_name("left");
            match next.filter(|_| node.kind() == "binary_expression") {
                Some(next) => node = next,
                None => return false,
            }
        }
        false
    }

    /// Whether `left` is `"https://" + host` or `Request.Scheme + "://" + host`, maybe with a port.
    pub(super) fn cs_left_names_server(&self, left: Node<'a>) -> bool {
        let mut node = left;
        for depth in 0..MAX_POLY_GUARD_DEPTH {
            if node.kind() != "binary_expression" {
                return match self.text(node) {
                    "\"https://\"" | "\"http://\"" => depth > 0,
                    // `Request.Scheme + "://" + host`
                    first => depth > 1 && first.ends_with("Request.Scheme"),
                };
            }
            match node.child_by_field_name("left") {
                Some(next) => node = next,
                None => return false,
            }
        }
        false
    }

    /// `value` behind the text `before`, which opens a query.
    pub(super) fn cs_in_query(before: &AbstractValue, value: AbstractValue) -> AbstractValue {
        if value.is_any_tainted() && !before.is_tainted_for(CWE_MASK_REDIRECT) {
            value.with_sanitized(URL_CHECKED)
        } else {
            value
        }
    }

    /// `Url.IsLocalUrl(model.ReturnUrl!)` or `returnUrl.IsLocalUrl()` held.
    pub(super) fn note_cs_checked_url(&self, func: &str, first: Option<&str>, env: &mut Env) {
        let (owner, method) = func.rsplit_once('.').unwrap_or(("", func));
        let value = match first {
            Some(first) => first,
            None if method == "IsLocalUrl" => owner,
            None => return,
        };
        let about_urls = ["Local", "Allowed", "Trusted", "Safe", "Return", "Redirect"]
            .iter()
            .any(|w| method.contains(w));
        if is_validator_name(func) && about_urls {
            Self::mark_cs_url(value, env);
        }
    }

    /// `string.IsNullOrEmpty(name)` held: there is no input in `name`.
    pub(super) fn note_cs_empty(func: &str, first: Option<&str>, env: &mut Env) {
        let asks = matches!(
            func,
            "string.IsNullOrEmpty"
                | "String.IsNullOrEmpty"
                | "string.IsNullOrWhiteSpace"
                | "String.IsNullOrWhiteSpace"
        );
        let Some(name) = first.filter(|name| asks && is_plain_ident(name)) else {
            return;
        };
        if env.get_var(name).is_any_tainted() {
            env.vars.insert(name.to_owned(), AbstractValue::Clean);
        }
    }

    fn mark_cs_url(value: &str, env: &mut Env) {
        let value = value.trim().trim_end_matches(['!', '?']);
        if value.contains('.') {
            env.mark_passed_check(value, URL_CHECKED);
        } else {
            env.mark_validated_url(value);
        }
    }

    /// `context != null` after `context = await x.GetAuthorizationContextAsync(returnUrl)`: the
    /// login server knows this address. True when `cond` was such a check.
    pub(super) fn note_cs_known_return_url(
        &self,
        cond: Node<'a>,
        holds: bool,
        env: &mut Env,
    ) -> bool {
        let test = self.text(cond).trim();
        let endings: &[&str] = if holds {
            &["!= null", "is not null"]
        } else {
            &["== null", "is null"]
        };
        let Some(name) = endings.iter().find_map(|e| test.strip_suffix(e)) else {
            return false;
        };
        let name = name.trim();
        if !is_plain_ident(name) {
            return false;
        }
        let set = format!("{name} = ");
        let mut values = self.fn_text.match_indices(&set).map(|(at, _)| {
            let value = &self.fn_text[at + set.len()..];
            value.split(';').next().unwrap_or(value)
        });
        let (Some(value), None) = (values.next(), values.next()) else {
            return false;
        };
        let asked = value
            .split_once(".GetAuthorizationContextAsync(")
            .and_then(|(_, rest)| rest.split(')').next());
        match asked {
            Some(url) => {
                Self::mark_cs_url(url, env);
                true
            }
            None => false,
        }
    }

    /// `name.StartsWith(".")` did not hold for a name without separators, so it is not `..`.
    pub(super) fn note_cs_no_dot_start(&self, func: &str, first: Node<'a>, env: &mut Env) {
        let Some((name, "StartsWith")) = func.rsplit_once('.') else {
            return;
        };
        let start = self.text(first).trim();
        let one = matches!(env.get_var(name), AbstractValue::Sanitized(m) if m & ONE_SEGMENT != 0);
        if one && (start.starts_with("\".\"") || start.starts_with("'.'")) {
            env.mark_no_parent_steps(name);
        }
    }
}
