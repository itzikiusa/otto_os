//! String literals of the lowered languages.

/// Replace backslash escapes.
pub(crate) fn unescape(text: &str) -> String {
    if !text.contains('\\') {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('b' | 'f' | '0') => {}
            Some('u') => {
                while chars.peek() == Some(&'u') {
                    chars.next();
                }
                let hex: String = chars.by_ref().take(4).collect();
                if let Some(c) = u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                    out.push(c);
                }
            }
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// The text of a multi-line literal without its common indentation.
pub(crate) fn dedent(text: &str) -> String {
    let body = text
        .strip_prefix("\r\n")
        .or_else(|| text.strip_prefix('\n'));
    let Some(body) = body else {
        return text.to_owned();
    };
    let indent = body
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| l.len() - l.trim_start().len())
        .min()
        .unwrap_or(0);
    let lines: Vec<&str> = body
        .lines()
        .map(|l| l.get(indent..).unwrap_or(""))
        .collect();
    lines.join("\n").trim_end().to_owned()
}

/// `fooBar` or `FooBar` split at capitals.
pub(crate) fn words(name: &str) -> Vec<String> {
    let chars: Vec<char> = name.chars().collect();
    let mut out: Vec<String> = Vec::new();
    let mut word = String::new();
    for (i, c) in chars.iter().enumerate() {
        if *c == '_' || *c == '-' {
            if !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            continue;
        }
        let after_lower = i > 0 && !chars[i - 1].is_uppercase();
        let before_lower = chars.get(i + 1).is_some_and(|n| n.is_lowercase());
        if c.is_uppercase() && !word.is_empty() && (after_lower || before_lower) {
            out.push(std::mem::take(&mut word));
        }
        word.push(*c);
    }
    if !word.is_empty() {
        out.push(word);
    }
    out
}

/// The camel case System.Text.Json writes: the leading run of capitals is
/// lowered, except its last one when a word starts there.
pub(crate) fn camel(name: &str) -> String {
    let chars: Vec<char> = name.chars().collect();
    let mut out = String::with_capacity(name.len());
    for (i, c) in chars.iter().enumerate() {
        let next_lower = chars
            .get(i + 1)
            .is_some_and(|n| !n.is_uppercase() && *n != ' ');
        if !c.is_uppercase() || (i > 0 && next_lower) {
            out.extend(&chars[i..]);
            break;
        }
        out.extend(c.to_lowercase());
    }
    out
}

pub(crate) fn snake(name: &str) -> String {
    joined(name, "_")
}

pub(crate) fn kebab(name: &str) -> String {
    joined(name, "-")
}

/// `userAgent` or `USER_AGENT` as the header `User-Agent`.
pub(crate) fn header_case(name: &str) -> String {
    words(name)
        .iter()
        .map(|w| {
            let mut chars = w.chars();
            chars.next().map_or(String::new(), |c| {
                c.to_uppercase()
                    .chain(chars.as_str().to_lowercase().chars())
                    .collect()
            })
        })
        .collect::<Vec<String>>()
        .join("-")
}

fn joined(name: &str, by: &str) -> String {
    words(name)
        .iter()
        .map(|w| w.to_lowercase())
        .collect::<Vec<_>>()
        .join(by)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_change_case() {
        assert_eq!(camel("OrderId"), "orderId");
        assert_eq!(camel("IPAddress"), "ipAddress");
        assert_eq!(camel("ID"), "id");
        assert_eq!(camel("already"), "already");
        assert_eq!(snake("createdAt"), "created_at");
        assert_eq!(kebab("SubscriptionManagement"), "subscription-management");
        assert_eq!(kebab("HTMLPage"), "html-page");
        assert_eq!(header_case("userAgent"), "User-Agent");
    }

    #[test]
    fn literals_are_decoded() {
        assert_eq!(unescape(r"a\\d+\n"), "a\\d+\n");
        assert_eq!(dedent("\n    a\n      b\n    "), "a\n  b");
    }
}
