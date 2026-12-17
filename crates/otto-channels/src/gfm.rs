//! GitHub-flavoured Markdown → channel dialects (integrations-2-03).
//!
//! Claude / Codex answer in GFM (`**bold**`, `[label](url)`, `## headings`,
//! pipe tables, fenced code). Neither channel renders that: Slack mrkdwn shows
//! the markup literally, and Telegram's legacy `Markdown` parse mode rejects
//! common agent text (an unpaired `_` in `snake_case`, `**`) so the reply fell
//! back to raw markup. `send_formatted` runs the text through one of these
//! converters first:
//!
//! - [`to_slack_mrkdwn`]: `**x**`/`*x*` → `*x*`, `_x_` → `_x_`, `~~x~~` →
//!   `~x~`, `[l](u)` → `<u|l>`, headings → bold lines, bullets → `•`, tables →
//!   an aligned code block. No escaping, so a caller that already writes
//!   Slack's `<url|label>` keeps working.
//! - [`to_telegram_html`]: the same structure as `parse_mode: "HTML"` with
//!   every text run HTML-escaped and every tag balanced (HTML mode is far more
//!   forgiving than legacy Markdown). A single `*x*` renders bold, as legacy
//!   Markdown did for the callers that wrote Telegram-style text.
//!
//! `_` only opens/closes emphasis at a word boundary, so `snake_case` and
//! `__init__`-style identifiers stay literal. Code spans and fenced blocks are
//! never reformatted.

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dialect {
    Slack,
    TelegramHtml,
}

#[derive(Clone, Copy)]
enum Style {
    Bold,
    Italic,
    Strike,
}

impl Dialect {
    #[inline]
    fn push_char(self, out: &mut String, c: char) {
        match self {
            Dialect::Slack => out.push(c),
            Dialect::TelegramHtml => match c {
                '&' => out.push_str("&amp;"),
                '<' => out.push_str("&lt;"),
                '>' => out.push_str("&gt;"),
                _ => out.push(c),
            },
        }
    }
    fn open_style(self, style: Style) -> &'static str {
        match (self, style) {
            (Dialect::Slack, Style::Bold) => "*",
            (Dialect::Slack, Style::Italic) => "_",
            (Dialect::Slack, Style::Strike) => "~",
            (Dialect::TelegramHtml, Style::Bold) => "<b>",
            (Dialect::TelegramHtml, Style::Italic) => "<i>",
            (Dialect::TelegramHtml, Style::Strike) => "<s>",
        }
    }
    fn close_style(self, style: Style) -> &'static str {
        match (self, style) {
            (Dialect::Slack, Style::Bold) => "*",
            (Dialect::Slack, Style::Italic) => "_",
            (Dialect::Slack, Style::Strike) => "~",
            (Dialect::TelegramHtml, Style::Bold) => "</b>",
            (Dialect::TelegramHtml, Style::Italic) => "</i>",
            (Dialect::TelegramHtml, Style::Strike) => "</s>",
        }
    }
    fn push_code(self, out: &mut String, code: &str) {
        match self {
            Dialect::Slack => {
                out.push('`');
                out.push_str(code);
                out.push('`');
            }
            Dialect::TelegramHtml => {
                out.push_str("<code>");
                push_html_escaped(out, code, false);
                out.push_str("</code>");
            }
        }
    }
    fn push_link(self, out: &mut String, url: &str, label: &[char]) {
        match self {
            // Slack can't format inside a link label, and `|` / `>` would end
            // the `<url|label>` token early.
            Dialect::Slack => {
                let label: String = label
                    .iter()
                    .filter(|c| !matches!(c, '*' | '`' | '|' | '<' | '>'))
                    .collect();
                out.push('<');
                out.push_str(url);
                if !label.trim().is_empty() && label != url {
                    out.push('|');
                    out.push_str(&label);
                }
                out.push('>');
            }
            Dialect::TelegramHtml => {
                out.push_str("<a href=\"");
                push_html_escaped(out, url, true);
                out.push_str("\">");
                inline_into(self, label, out);
                out.push_str("</a>");
            }
        }
    }
    fn push_block(self, out: &mut String, lines: &[&str]) {
        match self {
            Dialect::Slack => {
                out.push_str("```\n");
                for (idx, line) in lines.iter().enumerate() {
                    if idx > 0 {
                        out.push('\n');
                    }
                    out.push_str(line);
                }
                out.push_str("\n```");
            }
            Dialect::TelegramHtml => {
                out.push_str("<pre>");
                for (idx, line) in lines.iter().enumerate() {
                    if idx > 0 {
                        out.push('\n');
                    }
                    push_html_escaped(out, line, false);
                }
                out.push_str("</pre>");
            }
        }
    }
    fn push_block_owned(self, out: &mut String, lines: &[String]) {
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        self.push_block(out, &refs);
    }
}

/// Stream-write HTML-escaped slices directly into `out`, bulk-copying clean
/// byte spans between special characters.
fn push_html_escaped(out: &mut String, s: &str, escape_quotes: bool) {
    let mut last = 0;
    for (idx, b) in s.bytes().enumerate() {
        let esc = match b {
            b'&' => "&amp;",
            b'<' => "&lt;",
            b'>' => "&gt;",
            b'"' if escape_quotes => "&quot;",
            _ => continue,
        };
        if idx > last {
            out.push_str(&s[last..idx]);
        }
        out.push_str(esc);
        last = idx + 1;
    }
    if last < s.len() {
        out.push_str(&s[last..]);
    }
}

/// GFM → Slack mrkdwn (for `chat.postMessage` with `mrkdwn: true`).
pub fn to_slack_mrkdwn(md: &str) -> String {
    convert(Dialect::Slack, md)
}

/// GFM → Telegram HTML (for `sendMessage` with `parse_mode: "HTML"`).
pub fn to_telegram_html(md: &str) -> String {
    convert(Dialect::TelegramHtml, md)
}

fn convert(d: Dialect, md: &str) -> String {
    let lines: Vec<&str> = md.lines().collect();
    let mut out = String::with_capacity(md.len() + md.len() / 8);
    let mut i = 0;
    let mut first = true;
    while i < lines.len() {
        if !first {
            out.push('\n');
        }
        first = false;
        let t = lines[i].trim_start();
        // Fenced code block: verbatim (the language tag is dropped — Slack
        // would print it as the first line). Per CommonMark, a closing fence
        // must use the same fence char, be at least as long as the opening
        // fence, and contain only optional trailing spaces/tabs (no info string).
        if let Some((fence_ch, fence_len)) = opening_fence(t) {
            let mut body: Vec<&str> = Vec::new();
            i += 1;
            while i < lines.len() && !is_closing_fence(lines[i], fence_ch, fence_len) {
                body.push(lines[i]);
                i += 1;
            }
            i += 1; // the closing fence (absent at EOF is fine)
            d.push_block(&mut out, &body);
            continue;
        }
        // Pipe table: a header row followed by a `|---|` separator row.
        if t.contains('|') && lines.get(i + 1).is_some_and(|n| is_table_sep(n.trim())) {
            let mut rows = Vec::new();
            while i < lines.len() && lines[i].contains('|') && !lines[i].trim().is_empty() {
                rows.push(lines[i]);
                i += 1;
            }
            d.push_block_owned(&mut out, &render_table(&rows));
            continue;
        }
        convert_line_into(d, lines[i], &mut out);
        i += 1;
    }
    out
}

fn opening_fence(trimmed: &str) -> Option<(u8, usize)> {
    let ch = *trimmed.as_bytes().first()?;
    if ch != b'`' && ch != b'~' {
        return None;
    }
    let len = trimmed.bytes().take_while(|&b| b == ch).count();
    if len < 3 {
        return None;
    }
    // CommonMark: backtick fence info strings cannot contain backticks
    // (otherwise e.g. ```` ```inline``` ```` is a code span, not a block).
    if ch == b'`' && trimmed[len..].contains('`') {
        return None;
    }
    Some((ch, len))
}

fn is_closing_fence(line: &str, fence_ch: u8, min_len: usize) -> bool {
    let t = line.trim_start();
    let len = t.bytes().take_while(|&b| b == fence_ch).count();
    len >= min_len && t[len..].trim_matches([' ', '\t']).is_empty()
}

fn is_table_sep(t: &str) -> bool {
    t.contains('|')
        && t.contains('-')
        && t.chars().all(|c| matches!(c, '|' | '-' | ':' | ' ' | '\t'))
}

/// Pipe-table rows → aligned plain-text lines (the separator row becomes a
/// dashed rule). Emphasis/backticks are stripped: a code block shows them raw.
fn clean_table_cell(s: &str) -> String {
    if !s.contains('*') && !s.contains('`') {
        return s.to_string();
    }
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(bytes.len());
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'`' {
            out.push_str(&s[start..i]);
            i += 1;
            start = i;
        } else if bytes[i] == b'*' && i + 1 < bytes.len() && bytes[i + 1] == b'*' {
            out.push_str(&s[start..i]);
            i += 2;
            start = i;
        } else {
            i += 1;
        }
    }
    out.push_str(&s[start..]);
    out
}

fn render_table(rows: &[&str]) -> Vec<String> {
    let cells: Vec<Option<Vec<String>>> = rows
        .iter()
        .map(|r| {
            let t = r.trim();
            if is_table_sep(t) {
                return None;
            }
            let t = t.strip_prefix('|').unwrap_or(t);
            let t = t.strip_suffix('|').unwrap_or(t);
            Some(t.split('|').map(|c| clean_table_cell(c.trim())).collect())
        })
        .collect();
    let cols = cells.iter().flatten().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![0usize; cols];
    for row in cells.iter().flatten() {
        for (k, c) in row.iter().enumerate() {
            widths[k] = widths[k].max(c.chars().count());
        }
    }
    cells
        .iter()
        .map(|row| match row {
            None => widths
                .iter()
                .map(|w| "-".repeat(*w))
                .collect::<Vec<_>>()
                .join("-+-"),
            Some(row) => (0..cols)
                .map(|k| {
                    let c = row.get(k).map(String::as_str).unwrap_or("");
                    let pad = widths[k].saturating_sub(c.chars().count());
                    format!("{c}{}", " ".repeat(pad))
                })
                .collect::<Vec<_>>()
                .join(" | ")
                .trim_end()
                .to_string(),
        })
        .collect()
}

fn convert_line_into(d: Dialect, line: &str, out: &mut String) {
    let t = line.trim_start();
    let indent = &line[..line.len() - t.len()];
    // ATX heading → a bold line.
    let hashes = t.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&hashes) && (t.len() == hashes || t[hashes..].starts_with(' ')) {
        let text = t[hashes..]
            .trim()
            .trim_end_matches('#')
            .trim()
            .replace("**", "");
        if text.is_empty() {
            return;
        }
        let chars: Vec<char> = text.chars().collect();
        out.push_str(d.open_style(Style::Bold));
        inline_into(d, &chars, out);
        out.push_str(d.close_style(Style::Bold));
        return;
    }
    // Thematic break.
    let mut non_ws = 0usize;
    let mut break_char: Option<char> = None;
    let mut is_break = true;
    for c in t.chars() {
        if c.is_whitespace() {
            continue;
        }
        non_ws += 1;
        match break_char {
            None if matches!(c, '-' | '*' | '_') => break_char = Some(c),
            Some(prev) if prev == c => {}
            _ => {
                is_break = false;
                break;
            }
        }
    }
    if is_break && non_ws >= 3 {
        out.push_str("──────────");
        return;
    }
    // Bullet → `•` (a leading `* ` would otherwise read as emphasis).
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = t.strip_prefix(marker) {
            let chars: Vec<char> = rest.chars().collect();
            out.push_str(indent);
            out.push_str("• ");
            inline_into(d, &chars, out);
            return;
        }
    }
    let chars: Vec<char> = line.chars().collect();
    inline_into(d, &chars, out);
}

fn inline_into(d: Dialect, s: &[char], out: &mut String) {
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        if c == '`' {
            let run = s[i..].iter().take_while(|c| **c == '`').count();
            if let Some(end) = find_backtick_close(s, i + run, run) {
                let code: String = s[i + run..end].iter().collect();
                d.push_code(out, code.trim());
                i = end + run;
            } else {
                for _ in 0..run {
                    out.push('`');
                }
                i += run;
            }
            continue;
        }
        if c == '[' || (c == '!' && s.get(i + 1) == Some(&'[')) {
            let start = if c == '!' { i + 1 } else { i };
            if let Some((label, url, next)) = parse_link(s, start) {
                d.push_link(out, &url, label);
                i = next;
                continue;
            }
        }
        if let Some((style, dl)) = delim_at(s, i) {
            if let Some(end) = find_close(s, i, dl) {
                out.push_str(d.open_style(style));
                inline_into(d, &s[i + dl.len()..end], out);
                out.push_str(d.close_style(style));
                i = end + dl.len();
                continue;
            }
            // Unmatched: emit the whole delimiter literally.
            for &dc in dl {
                d.push_char(out, dc);
            }
            i += dl.len();
            continue;
        }
        d.push_char(out, c);
        i += 1;
    }
}

const BOLD: &[char] = &['*', '*'];
const STRIKE: &[char] = &['~', '~'];
const STAR: &[char] = &['*'];
const UNDER: &[char] = &['_'];

fn delim_at(s: &[char], i: usize) -> Option<(Style, &'static [char])> {
    let rest = &s[i..];
    if rest.starts_with(BOLD) {
        Some((Style::Bold, BOLD))
    } else if rest.starts_with(STRIKE) {
        Some((Style::Strike, STRIKE))
    } else if rest.starts_with(STAR) {
        // Bold, not italic: Slack's `*x*` is bold, and Telegram legacy
        // Markdown callers wrote `*x*` for bold too.
        Some((Style::Bold, STAR))
    } else if rest.starts_with(UNDER) {
        Some((Style::Italic, UNDER))
    } else {
        None
    }
}

/// The index of the delimiter closing the one opened at `i`, if the run is a
/// real emphasis: non-empty, no whitespace just inside either delimiter, and
/// (for `_`) word boundaries outside both.
fn find_close(s: &[char], i: usize, dl: &[char]) -> Option<usize> {
    let open_end = i + dl.len();
    if s.get(open_end).is_none_or(|c| c.is_whitespace()) {
        return None;
    }
    let underscore = dl == UNDER;
    if underscore && i > 0 && s[i - 1].is_alphanumeric() {
        return None;
    }
    let mut j = open_end + 1;
    while j + dl.len() <= s.len() {
        if s[j] == '`' {
            // Never close inside a code span.
            let run = s[j..].iter().take_while(|c| **c == '`').count();
            if let Some(end) = find_backtick_close(s, j + run, run) {
                j = end + run;
                continue;
            }
        }
        if s[j..].starts_with(dl)
            && !s[j - 1].is_whitespace()
            && !(dl == STAR && (s.get(j + 1) == Some(&'*') || s[j - 1] == '*'))
            && !(underscore && s.get(j + 1).is_some_and(|c| c.is_alphanumeric()))
        {
            return Some(j);
        }
        j += 1;
    }
    None
}

fn find_backtick_close(s: &[char], from: usize, run: usize) -> Option<usize> {
    let mut j = from;
    while j < s.len() {
        if s[j] == '`' {
            let n = s[j..].iter().take_while(|c| **c == '`').count();
            if n == run {
                return Some(j);
            }
            j += n;
        } else {
            j += 1;
        }
    }
    None
}

/// `[label](url "title")` starting at `s[start] == '['` → (label, url, index
/// after the `)`).
fn parse_link(s: &[char], start: usize) -> Option<(&[char], String, usize)> {
    let mut depth = 0usize;
    let mut k = start;
    let close = loop {
        match s.get(k)? {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    break k;
                }
            }
            _ => {}
        }
        k += 1;
    };
    if s.get(close + 1) != Some(&'(') {
        return None;
    }
    let mut depth = 0usize;
    let mut k = close + 1;
    let end = loop {
        match s.get(k)? {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    break k;
                }
            }
            _ => {}
        }
        k += 1;
    };
    let target: String = s[close + 2..end].iter().collect();
    let url = target
        .split_whitespace()
        .next()?
        .trim_start_matches('<')
        .trim_end_matches('>')
        .to_string();
    if url.is_empty() {
        return None;
    }
    Some((&s[start + 1..close], url, end + 1))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A typical agent answer: heading, bold, a link, snake_case, inline and
    /// fenced code, a bullet list and a pipe table.
    const ANSWER: &str = "## Summary\n\
I fixed **two bugs** in `parse_args` — see [PR #12](https://github.com/o/r/pull/12).\n\
\n\
- the `max_rows` cap & retention\n\
* a <tag> in snake_case_name\n\
\n\
| File | Change |\n\
|------|--------|\n\
| **a.rs** | `fix` |\n\
| bb.rs | tests |\n\
\n\
```rust\n\
let x = a < b && c;\n\
```";

    #[test]
    fn slack_converts_a_typical_agent_answer() {
        let out = to_slack_mrkdwn(ANSWER);
        let want = [
            "*Summary*",
            "I fixed *two bugs* in `parse_args` — see <https://github.com/o/r/pull/12|PR #12>.",
            "",
            "• the `max_rows` cap & retention",
            "• a <tag> in snake_case_name",
            "",
            "```",
            "File  | Change",
            "------+-------",
            "a.rs  | fix",
            "bb.rs | tests",
            "```",
            "",
            "```",
            "let x = a < b && c;",
            "```",
        ]
        .join("\n");
        assert_eq!(out, want);
    }

    #[test]
    fn telegram_html_escapes_and_balances() {
        let out = to_telegram_html(ANSWER);
        assert!(out.starts_with("<b>Summary</b>\n"), "{out}");
        assert!(out.contains("I fixed <b>two bugs</b> in <code>parse_args</code>"));
        assert!(out.contains("<a href=\"https://github.com/o/r/pull/12\">PR #12</a>"));
        assert!(out.contains("• the <code>max_rows</code> cap &amp; retention"));
        // Raw `<tag>` is escaped; snake_case stays literal (no <i>).
        assert!(out.contains("• a &lt;tag&gt; in snake_case_name"));
        assert!(out.contains("<pre>File  | Change\n"), "{out}");
        assert!(out.contains("<pre>let x = a &lt; b &amp;&amp; c;</pre>"));
        // Every tag is closed.
        for tag in ["b", "i", "s", "code", "pre", "a"] {
            let opens =
                out.matches(&format!("<{tag}>")).count() + out.matches(&format!("<{tag} ")).count();
            assert_eq!(
                opens,
                out.matches(&format!("</{tag}>")).count(),
                "{tag}: {out}"
            );
        }
    }

    #[test]
    fn emphasis_edge_cases_stay_literal() {
        // Unpaired / spaced delimiters and arithmetic are not emphasis.
        assert_eq!(to_telegram_html("2 * 3 * 4"), "2 * 3 * 4");
        assert_eq!(to_telegram_html("a **b"), "a **b");
        assert_eq!(to_telegram_html("call foo_bar_baz()"), "call foo_bar_baz()");
        assert_eq!(
            to_telegram_html("_it_ and ~~gone~~"),
            "<i>it</i> and <s>gone</s>"
        );
        assert_eq!(to_slack_mrkdwn("_it_ and ~~gone~~"), "_it_ and ~gone~");
        // Slack-style input that callers already write survives.
        assert_eq!(
            to_slack_mrkdwn("*Done* <https://x|x>"),
            "*Done* <https://x|x>"
        );
        // Markup inside a code span is not converted.
        assert_eq!(to_slack_mrkdwn("`**x**`"), "`**x**`");
        assert_eq!(to_telegram_html("`**x**`"), "<code>**x**</code>");
    }

    #[test]
    fn links_with_parentheses_and_bare_labels() {
        assert_eq!(
            to_slack_mrkdwn("[wiki](https://en.wikipedia.org/wiki/Rust_(language))"),
            "<https://en.wikipedia.org/wiki/Rust_(language)|wiki>"
        );
        assert_eq!(
            to_telegram_html("[a & b](https://x.test/?a=1&b=2)"),
            "<a href=\"https://x.test/?a=1&amp;b=2\">a &amp; b</a>"
        );
        // Not a link: literal brackets.
        assert_eq!(to_slack_mrkdwn("[x] done"), "[x] done");
    }

    #[test]
    fn nested_four_backtick_fenced_block_does_not_close_prematurely() {
        let md = "````markdown\n```rust\nlet x = 1;\n```\n````";
        let slack = to_slack_mrkdwn(md);
        assert_eq!(slack, "```\n```rust\nlet x = 1;\n```\n```");
        let tg = to_telegram_html(md);
        assert_eq!(tg, "<pre>```rust\nlet x = 1;\n```</pre>");

        // A 3-backtick block also must not close on a line carrying an info string.
        let md2 = "```\n```rust\nlet y = 2;\n```";
        assert_eq!(to_telegram_html(md2), "<pre>```rust\nlet y = 2;</pre>");
    }
}
