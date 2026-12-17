//! Fenced-block fallback: an agent asked to edit a file sometimes prints the
//! result as a fenced code block instead (and the offline E2E stub always
//! does). Shared by every assist engine (canvas, Design Hall, product
//! mockups) so the rule is the same everywhere.

/// The trimmed contents of the first ```` ```<lang> ```` fenced block in `raw`,
/// or `None` when there is none or it is empty.
pub fn extract_fenced(raw: &str, lang: &str) -> Option<String> {
    let open = format!("```{lang}");
    let mut search = raw;
    while let Some(start) = search.find(&open) {
        let after_open = &search[start + open.len()..];
        // Require a language token boundary (newline, CR, or whitespace) so
        // `lang = "json"` does not match a ```` ```json5 ```` fence.
        let rest_of_line_end = after_open.find('\n');
        let info_tail = rest_of_line_end.map_or(after_open, |nl| &after_open[..nl]);
        let boundary_ok = info_tail
            .chars()
            .next()
            .is_some_and(|c| c == '\r' || c == ' ' || c == '\t')
            || info_tail.is_empty();
        if boundary_ok {
            let nl = rest_of_line_end?;
            let after = &after_open[nl + 1..];
            let end = after.find("```")?;
            let body = after[..end].trim();
            if !body.is_empty() {
                return Some(body.to_string());
            }
            return None;
        }
        // Advance past this prefix-colliding fence and keep looking.
        search = after_open;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_block_of_the_language_trimmed() {
        let raw = "Built it.\n\n```html\n<!doctype html><body>hi</body>\n```\n```html\nx\n```";
        assert_eq!(
            extract_fenced(raw, "html").as_deref(),
            Some("<!doctype html><body>hi</body>")
        );
        assert_eq!(
            extract_fenced("```mermaid\nflowchart TD\n  A-->B\n```", "mermaid").as_deref(),
            Some("flowchart TD\n  A-->B")
        );
        assert!(extract_fenced("no fence", "html").is_none());
        assert!(
            extract_fenced("```json\n  \n```", "json").is_none(),
            "empty"
        );
        assert!(
            extract_fenced("```json\n{\"a\":1}", "json").is_none(),
            "unclosed"
        );
    }

    #[test]
    fn skips_prefix_colliding_language_and_handles_crlf() {
        let raw = "```json5\n{a: 1}\n```\n\n```json\r\n{\"ok\":true}\r\n```";
        assert_eq!(
            extract_fenced(raw, "json").as_deref(),
            Some("{\"ok\":true}")
        );
        assert!(extract_fenced("```json5\n{a: 1}\n```", "json").is_none());
    }
}
