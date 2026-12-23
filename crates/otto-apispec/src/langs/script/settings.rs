//! Settings that come from outside, as the example file of a repository has them.
//!
//! Only what names a path and looks like one is taken; anything else in such a
//! file is not looked at.

use super::Sources;

/// Files that show how to set up the environment, best first.
fn rank(rel: &str) -> Option<usize> {
    let name = rel.rsplit('/').next().unwrap_or(rel).to_ascii_lowercase();
    if !name.split(['.', '-', '_']).any(|part| part == "env") {
        return None;
    }
    let is = |words: &[&str]| {
        words
            .iter()
            .any(|w| name.split(['.', '-', '_']).any(|part| part == *w))
    };
    if is(&[
        "test", "testing", "py", "js", "ts", "sh", "yml", "yaml", "json", "md",
    ]) {
        return None;
    }
    if is(&[
        "example", "sample", "template", "dist", "default", "defaults", "tmpl", "tpl",
    ]) {
        return Some(0);
    }
    (name == ".env" || is(&["development", "dev", "production", "prod", "local"])).then_some(1)
}

pub(crate) fn is_env_file(rel: &str) -> bool {
    rank(rel).is_some()
}

/// Whether the name of a setting says that it is part of a path.
fn names_a_path(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    [
        "prefix",
        "path",
        "root",
        "mount",
        "route",
        "version",
        "base",
        "endpoint",
        "namespace",
    ]
    .iter()
    .any(|w| low.contains(w))
}

fn is_a_path(text: &str) -> bool {
    !text.is_empty()
        && text.len() < 80
        && !text.contains("//")
        && !text.contains("..")
        && text.chars().any(char::is_alphabetic)
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.' | '~'))
}

fn value_in(text: &str, name: &str) -> Option<String> {
    for line in text.lines() {
        let line = line.trim_start();
        let line = line.strip_prefix("export ").unwrap_or(line);
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if key.trim() != name {
            continue;
        }
        let value = value.trim();
        let value = match value.chars().next() {
            Some(quote @ ('"' | '\'')) => value[1..].split(quote).next().unwrap_or(""),
            _ => value.split(" #").next().unwrap_or("").trim(),
        };
        return is_a_path(value).then(|| value.to_owned());
    }
    None
}

impl Sources {
    /// The value an example file near the code gives a part of a path, with the
    /// name of that file.
    pub fn example(&self, name: &str, near: &str) -> Option<(String, String)> {
        if !names_a_path(name) {
            return None;
        }
        let shared = |rel: &str| {
            let folders = rel.split('/').count() - 1;
            let same = rel
                .split('/')
                .zip(near.split('/'))
                .take_while(|(a, b)| a == b)
                .count();
            (same.min(folders) == folders, same)
        };
        let mut found: Vec<_> = self
            .texts
            .iter()
            .filter_map(|(rel, text)| Some((rank(rel)?, rel, value_in(text, name)?)))
            .collect();
        found.sort_by_key(|(rank, rel, _)| (std::cmp::Reverse(shared(rel)), *rank));
        found
            .into_iter()
            .next()
            .map(|(_, rel, value)| (value, rel.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_in_an_example_file_is_found() {
        let texts = [
            (".env.example", "# where\nexport SHOP_PREFIX = '/shop' # below\nSHOP_KEY=abc\nSHOP_BASE_URL=https://x.test/a\n"),
            ("two/.env.sample", "SHOP_PREFIX=/two\n"),
            (".env.test", "OTHER_PREFIX=/no\n"),
        ];
        let sources = Sources {
            texts: texts.map(|(a, b)| (a.to_owned(), b.to_owned())).into(),
            paths: texts.map(|(a, _)| a.to_owned()).into(),
        };
        let find = |name: &str, near: &str| sources.example(name, near).map(|(v, _)| v);
        assert_eq!(find("SHOP_PREFIX", "app.py").as_deref(), Some("/shop"));
        assert_eq!(find("SHOP_PREFIX", "two/app.py").as_deref(), Some("/two"));
        assert_eq!(find("SHOP_KEY", "app.py"), None);
        assert_eq!(find("SHOP_BASE_URL", "app.py"), None);
        assert_eq!(find("OTHER_PREFIX", "app.py"), None);
    }
}
