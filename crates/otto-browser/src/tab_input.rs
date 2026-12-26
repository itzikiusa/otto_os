//! What a caller may put into a tab: its address and its title.

use otto_core::{Error, Result};

/// Longest tab URL accepted (a data-URL paste or a runaway query string must
/// not become a multi-MB `browser_tabs` row).
const TAB_URL_MAX_CHARS: usize = 8 * 1024;
/// Longest stored tab title.
const TAB_TITLE_MAX_CHARS: usize = 300;

/// A tab URL must be a well-formed `http(s)` URL (or `about:blank`, the
/// live view's empty tab) — anything else would only fail later, after the
/// row (and, for an agent's `browser_navigate`, a visible tab) exists.
pub fn validate_tab_url(url: &str) -> Result<()> {
    let url = url.trim();
    if url.is_empty() {
        return Err(Error::Invalid("url is required".into()));
    }
    if url.chars().count() > TAB_URL_MAX_CHARS {
        return Err(Error::Invalid(format!(
            "url too long (max {TAB_URL_MAX_CHARS} chars)"
        )));
    }
    if url == "about:blank" {
        return Ok(());
    }
    let parsed =
        reqwest::Url::parse(url).map_err(|e| Error::Invalid(format!("invalid url: {e}")))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(Error::Invalid(format!(
            "unsupported url scheme {:?} (http or https only)",
            parsed.scheme()
        )));
    }
    Ok(())
}

/// A caller-supplied tab title, made safe for the prompt / note sinks the
/// title reaches (see `crate::extract_title`): whitespace — newlines
/// included — collapsed to single spaces, trimmed, length-capped.
pub fn clean_title(title: &str) -> String {
    title
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(TAB_TITLE_MAX_CHARS)
        .collect()
}
