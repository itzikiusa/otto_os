//! Reading the Snippetizer's reference pages (`pipeline-syntax/html` and
//! `pipeline-syntax/globals`, settled live on Jenkins 2.580.3): each step is a
//! `<dt class="step-title"><code>NAME</code>: Title</dt>` followed by its
//! `<dd class="step-body">` (an optional help `<div class="help">`, then
//! `<dl class="help-list mandatory|optional">` of `<dt class="help-title">` /
//! `<dd class="help-body">` parameter pairs with a `<strong>Type:</strong>`
//! line); "Advanced/Deprecated Steps" follow `steps-box advanced`. Globals
//! are `<dt id="NAME">` / `<dd>` in `steps variables root`, and `env`'s help
//! lists the environment variables in `<dl class="env-vars">`.
//!
//! The pages are generated XHTML, so a small tag scanner (element ends by
//! counting same-name tags) is enough; help text becomes Markdown.

use super::{Named, Param};

/// Step help kept per step / per parameter (the catalogue stays a few hundred KiB).
const STEP_DOC_MAX: usize = 3_000;
const PARAM_DOC_MAX: usize = 400;
const GLOBAL_DOC_MAX: usize = 2_000;

/// One step as the reference page documents it.
#[derive(Debug, Clone, PartialEq)]
pub struct HtmlStep {
    pub name: String,
    pub title: String,
    pub doc: String,
    pub params: Vec<Param>,
    pub advanced: bool,
}

/// Where `<tag` (followed by a space, `>` or `/`) next opens at or after `from`.
fn find_open(html: &str, from: usize, tag: &str) -> Option<usize> {
    let pat = format!("<{tag}");
    let mut i = from;
    while let Some(p) = html.get(i..)?.find(&pat) {
        let at = i + p;
        match html.as_bytes().get(at + pat.len()) {
            Some(b' ' | b'>' | b'/' | b'\n' | b'\t') => return Some(at),
            _ => i = at + pat.len(),
        }
    }
    None
}

/// The end (after its close tag) of the `tag` element opening at `start`;
/// the text end when it never closes.
fn element_end(html: &str, start: usize, tag: &str) -> usize {
    let close = format!("</{tag}>");
    let mut depth = 0usize;
    let mut i = start;
    loop {
        let open = find_open(html, i, tag);
        let shut = html.get(i..).and_then(|s| s.find(&close)).map(|p| p + i);
        match (open, shut) {
            (Some(o), Some(c)) if o < c => {
                depth += 1;
                i = o + tag.len() + 1;
            }
            (_, Some(c)) => {
                i = c + close.len();
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i;
                }
            }
            _ => return html.len(),
        }
    }
}

/// An element: its tag name, open tag text, inner range and end.
struct El<'a> {
    name: &'a str,
    open: &'a str,
    inner: (usize, usize),
}

const VOID: [&str; 7] = ["br", "hr", "img", "input", "meta", "link", "wbr"];

/// The top-level elements between `start` and `end`.
fn children(html: &str, start: usize, end: usize) -> Vec<El<'_>> {
    let mut out = Vec::new();
    let mut i = start;
    while let Some(p) = html.get(i..end).and_then(|s| s.find('<')) {
        let at = i + p;
        let Some(gt) = html[at..end].find('>').map(|g| at + g) else {
            break;
        };
        let open = &html[at..=gt];
        let name_end = open[1..]
            .find(|c: char| !c.is_ascii_alphanumeric())
            .map_or(open.len(), |n| n + 1);
        let name = &open[1..name_end];
        if name.is_empty() || open.starts_with("</") || open.starts_with("<!") {
            i = gt + 1;
            continue;
        }
        if VOID.contains(&name) || open.ends_with("/>") {
            i = gt + 1;
            continue;
        }
        let close = element_end(html, at, name).min(end);
        let inner_end = close.saturating_sub(name.len() + 3).max(gt + 1);
        out.push(El {
            name,
            open,
            inner: (gt + 1, inner_end),
        });
        i = close.max(gt + 1);
    }
    out
}

fn has_class(open: &str, class: &str) -> bool {
    open.split("class=\"")
        .nth(1)
        .and_then(|s| s.split('"').next())
        .is_some_and(|c| c.split_whitespace().any(|x| x == class))
}

/// Cut `s` to at most `max` bytes on a character boundary, with `…`.
fn cap(mut s: String, max: usize) -> String {
    if s.len() > max {
        let at = s.floor_char_boundary(max);
        s.truncate(at);
        s.push('…');
    }
    s
}

fn decode(text: &str, out: &mut String) {
    let mut rest = text;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        // Byte search: a multi-byte char straddling byte 10 must not panic
        // a `&str` slice. `&` and `;` are ASCII, so `semi` is a char boundary.
        let window = &rest.as_bytes()[..rest.len().min(10)];
        let Some(semi) = window.iter().position(|&b| b == b';') else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..semi];
        let ch = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => ent
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match ch {
            Some(c) => {
                out.push(c);
                rest = &rest[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
}

/// Help HTML as Markdown: paragraphs, `code`, fenced `<pre>`, lists, links
/// (http(s) only), bold / italic; every other tag dropped.
pub fn to_markdown(html: &str) -> String {
    let mut out = String::new();
    let mut pre = false;
    let mut href: Vec<Option<String>> = Vec::new();
    let mut i = 0;
    while i < html.len() {
        let Some(lt) = html[i..].find('<').map(|p| p + i) else {
            text(&html[i..], pre, &mut out);
            break;
        };
        text(&html[i..lt], pre, &mut out);
        let Some(gt) = html[lt..].find('>').map(|p| p + lt) else {
            break;
        };
        let tag = &html[lt + 1..gt];
        let closing = tag.starts_with('/');
        let name: String = tag
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        match name.as_str() {
            "pre" => {
                pre = !closing;
                out.push_str("\n```\n");
            }
            "code" | "tt" if !pre => out.push('`'),
            "strong" | "b" => out.push_str("**"),
            "em" | "i" => out.push('_'),
            "li" | "dt" if !closing => out.push_str("\n- "),
            "dd" if !closing => out.push_str(": "),
            "p" | "div" | "br" | "ul" | "ol" | "dl" | "table" | "tr" | "h1" | "h2" | "h3"
            | "h4" => out.push_str("\n\n"),
            "a" if !closing => {
                let url = tag
                    .split("href=\"")
                    .nth(1)
                    .and_then(|s| s.split('"').next())
                    .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
                    .map(str::to_string);
                if url.is_some() {
                    out.push('[');
                }
                href.push(url);
            }
            "a" => {
                if let Some(Some(url)) = href.pop() {
                    out.push_str(&format!("]({url})"));
                }
            }
            _ => {}
        }
        i = gt + 1;
    }
    tidy(&out)
}

fn text(raw: &str, pre: bool, out: &mut String) {
    if pre {
        decode(raw, out);
        return;
    }
    let mut collapsed = String::with_capacity(raw.len());
    let mut space = false;
    for c in raw.chars() {
        if c.is_whitespace() {
            if !space {
                collapsed.push(' ');
            }
            space = true;
        } else {
            collapsed.push(c);
            space = false;
        }
    }
    decode(&collapsed, out);
}

/// Trim lines outside code fences and keep at most one blank line in a row.
fn tidy(md: &str) -> String {
    let mut out = String::new();
    let mut fence = false;
    let mut blank = true;
    for line in md.lines() {
        if line.trim() == "```" {
            fence = !fence;
            out.push_str("```\n");
            blank = false;
            continue;
        }
        let line = if fence { line.trim_end() } else { line.trim() };
        if line.is_empty() && !fence {
            if !blank {
                out.push('\n');
            }
            blank = true;
            continue;
        }
        out.push_str(line);
        out.push('\n');
        blank = false;
    }
    out.trim().to_string()
}

/// The first paragraph of Markdown, capped.
fn first_paragraph(md: &str, max: usize) -> String {
    cap(md.split("\n\n").next().unwrap_or("").to_string(), max)
}

/// Parameters of one `<dl class="help-list …">`.
fn params(html: &str, dl: &El<'_>, required: bool, out: &mut Vec<Param>) {
    let kids = children(html, dl.inner.0, dl.inner.1);
    for pair in kids.windows(2) {
        let (dt, dd) = (&pair[0], &pair[1]);
        if dt.name != "dt" || !has_class(dt.open, "help-title") || dd.name != "dd" {
            continue;
        }
        let head = &html[dt.inner.0..dt.inner.1];
        let Some(name) = head
            .split("<code>")
            .nth(1)
            .and_then(|s| s.split("</code>").next())
        else {
            continue;
        };
        let mut doc = String::new();
        let mut ty = String::new();
        let mut nested = false;
        for el in children(html, dd.inner.0, dd.inner.1) {
            let inner = &html[el.inner.0..el.inner.1];
            if el.name == "div" && has_class(el.open, "help") && doc.is_empty() {
                doc = first_paragraph(&to_markdown(inner), PARAM_DOC_MAX);
            } else if el.name == "div" && inner.starts_with("<strong>Type:</strong>") {
                ty = to_markdown(&inner["<strong>Type:</strong>".len()..]);
            } else {
                nested = true;
            }
        }
        if ty.is_empty() && nested {
            ty = if html[dd.inner.0..dd.inner.1].contains("array-list-box") {
                "List".into()
            } else {
                "Object".into()
            };
        }
        out.push(Param {
            name: name.to_string(),
            ty,
            required,
            doc,
        });
    }
}

/// The starts of every `marker` in `html`, then `html.len()`: a page's entries
/// run from one to the next. (Anchoring on the entries keeps a stray tag in
/// one help text — core's label help has an unclosed `<dd>` — inside it.)
fn anchors(html: &str, marker: &str) -> Vec<usize> {
    let mut out: Vec<usize> = html.match_indices(marker).map(|(i, _)| i).collect();
    out.push(html.len());
    out
}

/// Every step of `pipeline-syntax/html`, in page order.
pub fn steps(html: &str) -> Vec<HtmlStep> {
    let advanced_at = html.find("steps-box advanced").unwrap_or(html.len());
    let at = anchors(html, "<dt class=\"step-title");
    let mut out = Vec::with_capacity(at.len().saturating_sub(1));
    for w in at.windows(2) {
        let (start, end) = (w[0], w[1]);
        let Some(dt_end) = html[start..end].find("</dt>").map(|p| start + p) else {
            continue;
        };
        let head_start = html[start..dt_end]
            .find('>')
            .map_or(dt_end, |g| start + g + 1);
        let Some((name, title)) = html[head_start..dt_end]
            .strip_prefix("<code>")
            .and_then(|s| s.split_once("</code>"))
        else {
            continue;
        };
        let mut step = HtmlStep {
            name: name.to_string(),
            title: to_markdown(title.trim_start_matches(':')),
            doc: String::new(),
            params: Vec::new(),
            advanced: start > advanced_at,
        };
        let body = dt_end.saturating_add("</dt>".len());
        if let Some(rest) = html.get(body..end) {
            if rest.starts_with("<dd") {
                let inner = rest.find('>').map_or(end, |g| body + g + 1);
                for el in children(html, inner, end) {
                    let Some(text) = html.get(el.inner.0..el.inner.1) else {
                        continue;
                    };
                    if el.name == "div" && has_class(el.open, "help") && step.doc.is_empty() {
                        step.doc = cap(to_markdown(text), STEP_DOC_MAX);
                    } else if el.name == "dl" && has_class(el.open, "help-list") {
                        params(html, &el, has_class(el.open, "mandatory"), &mut step.params);
                    }
                }
            }
        }
        out.push(step);
    }
    out
}

/// The global variables of `pipeline-syntax/globals` and the environment
/// variables `env`'s help lists.
pub fn globals(html: &str) -> (Vec<Named>, Vec<Named>) {
    let mut vars = Vec::new();
    let mut env = Vec::new();
    let Some(root) = html.find("steps variables root") else {
        return (vars, env);
    };
    let at = anchors(&html[root..], "<dt id=\"");
    for w in at.windows(2) {
        let Some(entry) = html.get(root + w[0]..root + w[1]) else {
            continue;
        };
        let Some(name) = entry
            .strip_prefix("<dt id=\"")
            .and_then(|s| s.split('"').next())
        else {
            continue;
        };
        let body = entry.split_once("<dd>").map_or("", |(_, b)| b);
        let (help, list) = match body.find("<dl class=\"env-vars\">") {
            Some(e) => (&body[..e], Some(&body[e..])),
            None => (body, None),
        };
        vars.push(Named {
            name: name.to_string(),
            doc: cap(to_markdown(help), GLOBAL_DOC_MAX),
        });
        // `<dt>NAME</dt><dd>…</dd>` pairs, up to the list's end.
        let list = list.map_or("", |l| l.split("</dl>").next().unwrap_or(l));
        for part in list.split("<dt>").skip(1) {
            let Some((name, rest)) = part.split_once("</dt>") else {
                continue;
            };
            let doc = rest.trim_start().strip_prefix("<dd>").unwrap_or("");
            let doc = doc.split("</dd>").next().unwrap_or(doc);
            env.push(Named {
                name: to_markdown(name),
                doc: first_paragraph(&to_markdown(doc), PARAM_DOC_MAX),
            });
        }
    }
    (vars, env)
}

#[cfg(test)]
mod decode_tests {
    use super::decode;

    #[test]
    fn decode_does_not_panic_when_multibyte_char_straddles_entity_window() {
        // `&` then 8 ASCII bytes, then a 3-byte `—` occupying bytes 9..12:
        // the 10-byte entity window ends inside the `—`.
        let text = "a &abcdefgh— b";
        let mut out = String::new();
        decode(text, &mut out);
        assert_eq!(out, text);

        let mut known = String::new();
        decode("x &lt; y — &amp;", &mut known);
        assert_eq!(known, "x < y — &");
    }
}
