//! Markdown → Confluence storage-format XHTML.
//!
//! The block tree from [`crate::markdown`] (the same parser the Jira ADF
//! emitter uses) is written as storage XHTML: `<h1>`–`<h6>`, `<p>` with
//! `<br />` hard breaks, `<strong>` / `<em>` / `<s>` / `<code>` / `<a href>`,
//! nested `<ul>` / `<ol start>` (a list item's first paragraph sits inline in
//! the `<li>`, so no `<p>`-in-`<li>` spacing), native `<ac:task-list>` tasks,
//! `<blockquote>`, the `code` macro with its `language` parameter and a CDATA
//! body (a `]]>` inside the code is split across two sections),
//! `info` / `tip` / `note` / `warning` panel macros for `> [!NOTE]`-style
//! callouts, `<hr />`, and `<table><tbody>` with a `<th>` header row (rows
//! padded to the widest, empty cells kept). Text and attribute values are
//! XML-escaped. [`markdown_to_storage`] runs the result through
//! [`crate::storage_check::validate_storage`] and refuses anything invalid.

use std::borrow::Cow;
use std::fmt::Write as _;

use otto_core::{Error, Result};

use crate::markdown::{inlines, normalize, para_spans, parse_blocks, Block, Inl, List, Mark};

/// Convert Markdown to validated Confluence storage XHTML.
pub fn markdown_to_storage(md: &str) -> Result<String> {
    let xhtml = markdown_to_storage_unchecked(md);
    crate::storage_check::validate_storage(&xhtml).map_err(|e| {
        Error::Invalid(format!(
            "the Markdown could not be converted to valid Confluence storage XHTML ({e}); \
             simplify the formatting around that element"
        ))
    })?;
    Ok(xhtml)
}

/// [`markdown_to_storage`] without the validation pass.
pub fn markdown_to_storage_unchecked(md: &str) -> String {
    let blocks = parse_blocks(&normalize(md), 0);
    let mut e = Emit::default();
    let mut out = String::with_capacity(md.len().saturating_add(md.len() / 4));
    e.blocks(&blocks, &mut out);
    out
}

/// Push XML-escaped text (`&`, `<`, `>`) directly into `out` in byte chunks
/// (zero extra allocations; single `push_str` when `s` has no special chars).
fn push_esc(out: &mut String, s: &str) {
    let bytes = s.as_bytes();
    let mut last = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let rep = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            _ => continue,
        };
        out.push_str(&s[last..i]);
        out.push_str(rep);
        last = i + 1;
    }
    out.push_str(&s[last..]);
}

/// Push XML-escaped attribute value (`&`, `<`, `>`, `"`, `'`) directly into `out`.
fn push_esc_attr(out: &mut String, s: &str) {
    let bytes = s.as_bytes();
    let mut last = 0usize;
    for (i, &b) in bytes.iter().enumerate() {
        let rep = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' => "&quot;",
            b'\'' => "&apos;",
            _ => continue,
        };
        out.push_str(&s[last..i]);
        out.push_str(rep);
        last = i + 1;
    }
    out.push_str(&s[last..]);
}

/// Push a CDATA section holding `s` directly into `out`; a `]]>` inside is
/// split across two sections without intermediate allocations when absent.
fn push_cdata(out: &mut String, s: &str) {
    out.push_str("<![CDATA[");
    let mut rest = s;
    while let Some(pos) = rest.find("]]>") {
        out.push_str(&rest[..pos]);
        out.push_str("]]]]><![CDATA[>");
        rest = &rest[pos + 3..];
    }
    out.push_str(rest);
    out.push_str("]]>");
}

/// Callout kind → Confluence panel macro (`info` blue, `tip` green, `note`
/// yellow, `warning` red).
fn panel_macro(kind: &str) -> &'static str {
    match kind {
        "TIP" | "SUCCESS" => "tip",
        "IMPORTANT" => "note",
        "WARNING" | "CAUTION" | "DANGER" | "ERROR" => "warning",
        _ => "info",
    }
}

/// Spans → inline XHTML. Marks nest link-outermost: `<a><strong><em><s><code>`.
fn inline(spans: &[Inl], extra: &[Mark], out: &mut String) {
    for s in spans {
        match s {
            Inl::Break => out.push_str("<br />"),
            Inl::Text(t, orig_marks) => {
                if t.is_empty() {
                    continue;
                }
                let marks: Cow<'_, [Mark]> = if extra.is_empty() || orig_marks.contains(&Mark::Code)
                {
                    Cow::Borrowed(orig_marks.as_slice())
                } else {
                    Cow::Owned(crate::markdown::with(orig_marks, extra))
                };
                let mut close: [&'static str; 5] = [""; 5];
                let mut close_len = 0usize;
                if let Some(Mark::Link(href)) = marks.iter().find(|m| matches!(m, Mark::Link(_))) {
                    if crate::markdown::is_safe_link_href(href) {
                        out.push_str("<a href=\"");
                        push_esc_attr(out, href);
                        out.push_str("\">");
                        close[close_len] = "</a>";
                        close_len += 1;
                    }
                }
                for (m, open, end) in [
                    (Mark::Strong, "<strong>", "</strong>"),
                    (Mark::Em, "<em>", "</em>"),
                    (Mark::Strike, "<s>", "</s>"),
                    (Mark::Code, "<code>", "</code>"),
                ] {
                    if marks.contains(&m) {
                        out.push_str(open);
                        close[close_len] = end;
                        close_len += 1;
                    }
                }
                push_esc(out, t);
                for &c in close[..close_len].iter().rev() {
                    out.push_str(c);
                }
            }
        }
    }
}

#[derive(Default)]
struct Emit {
    tasks: usize,
}

impl Emit {
    fn blocks(&mut self, blocks: &[Block], out: &mut String) {
        for b in blocks {
            self.block(b, out);
        }
    }

    fn block(&mut self, b: &Block, out: &mut String) {
        match b {
            Block::Heading(level, text) => {
                let _ = write!(out, "<h{level}>");
                inline(&inlines(text), &[], out);
                let _ = write!(out, "</h{level}>");
            }
            Block::Para(lines) => {
                let spans = para_spans(lines);
                if spans
                    .iter()
                    .any(|s| matches!(s, Inl::Text(t, _) if !t.is_empty()))
                {
                    out.push_str("<p>");
                    inline(&spans, &[], out);
                    out.push_str("</p>");
                }
            }
            Block::Code(lang, text) => {
                out.push_str("<ac:structured-macro ac:name=\"code\">");
                if !lang.is_empty() {
                    out.push_str("<ac:parameter ac:name=\"language\">");
                    push_esc(out, &lang.to_ascii_lowercase());
                    out.push_str("</ac:parameter>");
                }
                out.push_str("<ac:plain-text-body>");
                push_cdata(out, text);
                out.push_str("</ac:plain-text-body></ac:structured-macro>");
            }
            Block::Rule => out.push_str("<hr />"),
            Block::Quote(children) => {
                let start = out.len();
                out.push_str("<blockquote>");
                let body_start = out.len();
                self.blocks(children, out);
                if out.len() == body_start {
                    out.truncate(start);
                } else {
                    out.push_str("</blockquote>");
                }
            }
            Block::Panel(kind, children) => {
                out.push_str("<ac:structured-macro ac:name=\"");
                out.push_str(panel_macro(kind));
                out.push_str("\"><ac:rich-text-body>");
                self.blocks(children, out);
                out.push_str("</ac:rich-text-body></ac:structured-macro>");
            }
            Block::List(list) => self.list(list, out),
            Block::Table(rows) => {
                out.push_str("<table><tbody>");
                for (n, row) in rows.iter().enumerate() {
                    let (empty_cell, open_cell, close_cell) = if n == 0 {
                        ("<th><p /></th>", "<th><p>", "</p></th>")
                    } else {
                        ("<td><p /></td>", "<td><p>", "</p></td>")
                    };
                    out.push_str("<tr>");
                    for cell in row {
                        let spans = inlines(cell);
                        if spans.is_empty() {
                            out.push_str(empty_cell);
                        } else {
                            out.push_str(open_cell);
                            inline(&spans, &[], out);
                            out.push_str(close_cell);
                        }
                    }
                    out.push_str("</tr>");
                }
                out.push_str("</tbody></table>");
            }
        }
    }

    /// An item's content: a leading paragraph inline (no `<p>` inside the
    /// `<li>` / task body), every later block as a block.
    fn item_body(&mut self, blocks: &[Block], prefix: Option<&str>, out: &mut String) {
        let rest = match blocks.first() {
            Some(Block::Para(lines)) => {
                if let Some(p) = prefix {
                    out.push_str(p);
                }
                inline(&para_spans(lines), &[], out);
                &blocks[1..]
            }
            _ => {
                if let Some(p) = prefix {
                    out.push_str(p);
                }
                blocks
            }
        };
        self.blocks(rest, out);
    }

    fn list(&mut self, list: &List, out: &mut String) {
        let all_tasks = !list.items.is_empty() && list.items.iter().all(|it| it.task.is_some());
        if all_tasks && !list.ordered {
            out.push_str("<ac:task-list>");
            for it in &list.items {
                self.tasks += 1;
                let status = if it.task == Some(true) {
                    "complete"
                } else {
                    "incomplete"
                };
                use std::fmt::Write as _;
                let _ = write!(
                    out,
                    "<ac:task><ac:task-id>{}</ac:task-id><ac:task-status>{status}</ac:task-status><ac:task-body>",
                    self.tasks
                );
                self.item_body(&it.blocks, None, out);
                out.push_str("</ac:task-body></ac:task>");
            }
            out.push_str("</ac:task-list>");
            return;
        }
        if list.ordered {
            if list.start == 1 {
                out.push_str("<ol>");
            } else {
                use std::fmt::Write as _;
                let _ = write!(out, "<ol start=\"{}\">", list.start);
            }
        } else {
            out.push_str("<ul>");
        }
        for it in &list.items {
            out.push_str("<li>");
            let tick = it.task.map(|done| if done { "☑ " } else { "☐ " });
            self.item_body(&it.blocks, tick, out);
            out.push_str("</li>");
        }
        out.push_str(if list.ordered { "</ol>" } else { "</ul>" });
    }
}

#[cfg(test)]
mod scheme_tests {
    use super::*;

    #[test]
    fn storage_emitter_drops_disallowed_schemes_even_on_direct_marks() {
        let mut out = String::new();
        inline(
            &[Inl::Text(
                "evil".into(),
                vec![Mark::Link("javascript:alert(1)".into())],
            )],
            &[],
            &mut out,
        );
        assert_eq!(out, "evil");

        let html =
            markdown_to_storage("[x](javascript:alert(1)) and [ok](https://example.com)").unwrap();
        assert!(!html.contains("javascript:"), "{html}");
        assert!(
            html.contains("<a href=\"https://example.com\">ok</a>"),
            "{html}"
        );
    }

    #[test]
    fn perf_guard_markdown_to_storage_direct_push_parity() {
        let md = "# Title <1 & 2>\n\n> [!TIP]\n> Check [link](https://example.com?a=1&b='2') & **bold**\n\n```rust\nlet x = \"]]>\";\n```\n\n| Col A | Col B |\n| --- | --- |\n| `code` | val & <ok> |\n";
        let html = markdown_to_storage(md).unwrap();
        assert!(html.contains("<h1>Title &lt;1 &amp; 2&gt;</h1>"), "{html}");
        assert!(
            html.contains("href=\"https://example.com?a=1&amp;b=&apos;2&apos;\""),
            "{html}"
        );
        assert!(html.contains("]]]]><![CDATA[>"), "{html}");
        assert!(
            html.contains("<td><p>val &amp; &lt;ok&gt;</p></td>"),
            "{html}"
        );
    }
}
