//! Web addresses the code builds itself, and what a call may do with the input it is given.

use super::super::eval::{CWE_MASK_REDIRECT, CWE_MASK_XSS};
use super::super::url_safety::{FIXED_ORIGIN, FULLY_CHECKED, URL_CHECKED};
use super::*;

/// What a value is known to be safe for, with its marks.
fn marks(value: &AbstractValue) -> u32 {
    match value {
        AbstractValue::Sanitized(m) | AbstractValue::SafeFor(m) => *m,
        _ => 0,
    }
}

/// `left + right` for text. An address that an unread function returned is a guess, and what is
/// added after it says no more about the site it leads to.
pub(super) fn joined_text(op: &str, left: &AbstractValue, right: &AbstractValue) -> AbstractValue {
    let joined = eval_binary(op, left, right);
    if op == "+" && is_guess(left) && joined.is_any_tainted() {
        joined.with_sanitized(CWE_MASK_REDIRECT)
    } else {
        joined
    }
}

/// `request.path.replace(old, new)`: still a page of this site, unless the start is cut off.
pub(super) fn replaced_text(
    text: &AbstractValue,
    old: Option<&AbstractValue>,
    new: &AbstractValue,
) -> AbstractValue {
    let joined = text.join(new);
    // Only the address of this page has the one mark without the other.
    if marks(text) & (FIXED_ORIGIN | URL_CHECKED) != FIXED_ORIGIN || carries_input(new) {
        return joined;
    }
    let cuts = |v: Option<&AbstractValue>| match v {
        Some(AbstractValue::ConstStr(s)) => s.starts_with('/'),
        _ => true,
    };
    let opens = match new {
        AbstractValue::ConstStr(s) => (s.is_empty() || s.starts_with('/')) && cuts(old),
        _ => false,
    };
    if opens {
        super::super::url_safety::without_origin(joined)
    } else {
        joined.with_sanitized(FIXED_ORIGIN)
    }
}

/// Input that a form or serializer let through. It can be a number or one of a few choices, so only
/// its use as an address, which has to be text, is reported.
pub(super) fn form_input() -> AbstractValue {
    AbstractValue::Sanitized(FULLY_CHECKED & !super::super::eval::CWE_MASK_SSRF)
}

/// The answer of a helper that could not be followed to the end, but whose address is known.
pub(super) fn keep_origin(guess: AbstractValue, found: &AbstractValue) -> AbstractValue {
    let known = marks(found) & (URL_CHECKED | FIXED_ORIGIN);
    if known & FIXED_ORIGIN != 0 && guess.is_any_tainted() {
        guess.with_sanitized(known)
    } else {
        guess
    }
}

impl<'a> PyEvaluator<'a> {
    /// Calls that build the address of a page of this site, and text escaped for a query.
    pub(super) fn address_call(
        &self,
        (func, obj, method): (&str, &str, &str),
        pos: &[AbstractValue],
        kw: &HashMap<String, AbstractValue>,
        recv: &AbstractValue,
    ) -> Option<AbstractValue> {
        let own_site = URL_CHECKED | FIXED_ORIGIN;
        match method {
            "build_absolute_uri" if !obj.is_empty() => {
                let given = pos.first().or_else(|| kw.get("location"));
                Some(match given {
                    None => AbstractValue::Tainted.with_sanitized(own_site),
                    // A full address in the argument is returned as it is.
                    Some(v) if v.is_any_tainted() && marks(v) & FIXED_ORIGIN == 0 => v.clone(),
                    Some(v) if v.is_any_tainted() => v.with_sanitized(own_site),
                    Some(_) => AbstractValue::Unknown.with_sanitized(own_site | CWE_MASK_XSS),
                })
            }
            "reverse" | "url_for"
                if self.resolve_py_sanitizer_mask(func, obj, method) == Some(CWE_MASK_REDIRECT) =>
            {
                Some(match pos.first() {
                    Some(v) if !v.is_always_safe() => v.with_sanitized(own_site),
                    _ => AbstractValue::Unknown.with_sanitized(FULLY_CHECKED | FIXED_ORIGIN),
                })
            }
            "get" if obj.ends_with(".cleaned_data") || obj.ends_with(".validated_data") => {
                Some(recv.clone())
            }
            // `request.GET.urlencode()`
            "urlencode" if !obj.is_empty() && carries_input(recv) => {
                Some(AbstractValue::Sanitized(GUESSED))
            }
            "slugify" if !kw.contains_key("regex_pattern") => {
                let full = self.resolve_imported_prefix(func);
                let known = matches!(
                    full.as_str(),
                    "slugify.slugify"
                        | "django.utils.text.slugify"
                        | "django.template.defaultfilters.slugify"
                );
                let text = pos.first().filter(|_| known)?;
                Some(text.with_sanitized(FULLY_CHECKED | super::super::url_safety::ONE_SEGMENT))
            }
            _ => None,
        }
    }

    /// What a method may have stored in its object. Given the whole request, it may have kept some
    /// of the input, but nobody read what.
    pub(super) fn handed_on(
        &self,
        call: Node<'a>,
        pos: &[AbstractValue],
        kw: &HashMap<String, AbstractValue>,
        kw_raw: &HashMap<String, String>,
    ) -> AbstractValue {
        let whole = |text: &str| matches!(text, "request" | "self.request" | "req" | "self.req");
        let part = |value: &AbstractValue, text: &str| {
            if whole(text) && carries_input(value) {
                AbstractValue::Sanitized(GUESSED)
            } else {
                value.clone()
            }
        };
        let list = call
            .child_by_field_name("arguments")
            .filter(|a| a.kind() == "argument_list");
        let mut texts: Vec<&str> = Vec::new();
        if let Some(list) = list {
            let mut c = list.walk();
            for n in list.named_children(&mut c) {
                if !matches!(n.kind(), "keyword_argument" | "comment") {
                    texts.push(self.text(n));
                }
            }
        }
        let same = texts.len() == pos.len();
        let first = pos.iter().enumerate().map(|(i, value)| {
            let text = if same { texts[i] } else { "" };
            part(value, text)
        });
        let named = kw
            .iter()
            .map(|(name, value)| part(value, kw_raw.get(name).map_or("", String::as_str)));
        first
            .chain(named)
            .fold(AbstractValue::Unknown, |a, b| a.join(&b))
    }

    /// `Markup(x).unescape()` and `Markup(x).striptags()` give plain text, no page.
    pub(super) fn is_read_as_text(&self, call: Node<'a>, method: &str) -> bool {
        method == "Markup"
            && call
                .parent()
                .filter(|p| p.kind() == "attribute")
                .filter(|p| p.parent().is_some_and(|c| c.kind() == "call"))
                .and_then(|p| p.child_by_field_name("attribute"))
                .is_some_and(|a| matches!(self.text(a), "unescape" | "striptags"))
    }

    /// `HttpClient.send(self, request)`: a request this code sends, not one it received.
    pub(super) fn sends_request(&self, function: Node<'a>) -> bool {
        let name = function
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        !self.is_route_handler
            && ["Client", "Transport", "Adapter"]
                .iter()
                .any(|end| self.class.ends_with(end))
            && matches!(
                name.trim_start_matches('_'),
                "execute"
                    | "send"
                    | "send_request"
                    | "send_async"
                    | "handle_request"
                    | "handle_async_request"
            )
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::hits;

    const DJANGO: &str = "from django.shortcuts import redirect\nfrom django.urls import reverse\n";

    fn redirects(body: &str) -> Vec<u64> {
        hits(&format!("{DJANGO}def a(request, row):\n{body}"), "CWE-601")
    }

    #[test]
    fn a_page_of_this_site_with_a_query_is_no_open_redirect() {
        let safe = [
            "    return redirect(reverse('login') + '?next=' + request.GET['n'])\n",
            "    return redirect(f\"{reverse('login')}?next={request.GET['n']}\")\n",
            "    return redirect(request.build_absolute_uri())\n",
            "    return redirect(request.build_absolute_uri(reverse('a')) + '?q=' + request.GET['q'])\n",
            "    return redirect(request.path.replace('old', str(row)) + '?q=' + request.GET['q'])\n",
        ];
        for body in safe {
            assert!(redirects(body).is_empty(), "{body}");
        }
        let open = [
            "    return redirect(request.GET['n'] + reverse('login'))\n",
            "    return redirect(request.build_absolute_uri(request.GET['n']))\n",
            "    return redirect(request.path.replace('/x', '') + '?q=' + request.GET['q'])\n",
        ];
        for body in open {
            assert_eq!(redirects(body), [4], "{body}");
        }
    }

    #[test]
    fn an_object_that_saw_the_request_does_not_hold_the_address_the_client_wants() {
        assert!(redirects(
            "    row.redeem(request)\n    return redirect(row.get_absolute_url())\n"
        )
        .is_empty());
        assert!(redirects("    if row.is_open(request.GET['a']):\n        return redirect(row.target)\n    return redirect('/')\n").is_empty());
        assert_eq!(
            redirects(
                "    row = {}\n    row['to'] = request.GET['to']\n    return redirect(row['to'])\n"
            ),
            [6]
        );
    }

    #[test]
    fn the_answer_of_an_api_is_not_the_address_the_client_sent() {
        assert!(redirects("    client = make()\n    s = client.checkout.sessions.create(data=request.POST['p'])\n    return redirect(s.url)\n").is_empty());
        assert!(redirects("    to = row.find_address(request.GET['id'])\n    to += '&' + request.GET.urlencode()\n    return redirect(to)\n").is_empty());
        assert_eq!(redirects("    to = request.GET['to']\n    to += '&' + request.GET.urlencode()\n    return redirect(to)\n"), [6]);
    }

    #[test]
    fn a_helper_that_builds_the_address_keeps_the_host() {
        let src = "import requests\nfrom flask import request\nHOST = 'https://api.example.com'\ndef address(q):\n    params = {k: v for k, v in q.items()}\n    return f\"{HOST}/find?{params}\"\ndef open_address(q):\n    params = {k: v for k, v in q.items()}\n    return q['host'] + str(params)\ndef a():\n    return requests.get(address(request.args)).json()\ndef b():\n    return requests.get(open_address(request.args)).json()\n";
        assert_eq!(hits(src, "CWE-918"), [13]);
        // Nothing of the input is seen in the answer, but the helper was not understood.
        let unread = "import requests\nfrom flask import request\nHOST = 'https://api.example.com'\ndef address(q):\n    n = [1 for _ in 'ab']\n    return f\"{HOST}/find/{n}\"\ndef a():\n    return requests.get(address(request.args)).json()\n";
        assert!(hits(unread, "CWE-918").is_empty());
        let open = unread.replace("{HOST}/find/{n}", "{n}");
        assert_eq!(hits(&open, "CWE-918"), [8]);
    }

    #[test]
    fn unescaped_markup_is_plain_text() {
        let src = "from flask import request\nfrom markupsafe import Markup\ndef a():\n    return {'t': Markup(request.args['t']).striptags()}\ndef b():\n    return Markup(request.args['t'])\n";
        assert_eq!(hits(src, "CWE-79"), [6]);
    }

    #[test]
    fn a_client_class_gets_the_request_it_sends() {
        let file = |class: &str| {
            format!("import requests\nclass {class}:\n    def send(self, request):\n        return requests.get(request.args['url'])\n")
        };
        assert!(hits(&file("HttpClient"), "CWE-918").is_empty());
        assert_eq!(hits(&file("Fetcher"), "CWE-918"), [4]);
    }

    #[test]
    fn an_address_from_a_form_is_still_the_clients() {
        let page = |url: &str| {
            let src = format!("import requests\nfrom django.db import connection\nfrom forms import HookForm\ndef a(request):\n    form = HookForm(request.POST)\n    return requests.get({url})\n");
            hits(&src, "CWE-918")
        };
        assert_eq!(page("form.cleaned_data['url']"), [6]);
        assert_eq!(page("form.cleaned_data.get('url')"), [6]);
        assert!(page("'https://api.example.com/' + form.cleaned_data['name']").is_empty());
        let src = "from django.db import connection\ndef a(form, cur):\n    cur.execute('SELECT * FROM t LIMIT ' + str(form.cleaned_data['n']))\n";
        assert!(hits(src, "CWE-89").is_empty());
    }

    #[test]
    fn a_slug_is_no_path() {
        let src = "from flask import request\nfrom slugify import slugify\ndef a():\n    return open('/srv/' + slugify(request.args['n']))\ndef b():\n    return open('/srv/' + request.args['n'])\n";
        assert_eq!(hits(src, "CWE-22"), [6]);
    }
}
