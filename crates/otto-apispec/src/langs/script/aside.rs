//! Code the program itself imports from a folder that has the name of a folder
//! for tests: src/modules/test/test.routes.ts of a service that runs tests.

use std::collections::BTreeMap;

use super::{clean_path, dir_of, Sources};
use crate::langs::RepoFiles;

/// More files than this are never brought in.
const MOST: usize = 500;

/// Load what the code imports and what was left aside as a test. Named gives the
/// paths, without an ending, that a file may ask for.
pub(crate) fn bring_in(
    repo: &RepoFiles,
    sources: &mut Sources,
    endings: &[&str],
    index: &str,
    named: fn(&str, &str) -> Vec<String>,
) {
    let mut aside: BTreeMap<String, &str> = BTreeMap::new();
    for rel in repo.paths() {
        let Some((stem, end)) = rel.rsplit_once('.') else {
            continue;
        };
        if !endings.contains(&end)
            || sources.texts.contains_key(rel)
            || rel.contains("node_modules/")
        {
            continue;
        }
        if let Some(folder) = stem.strip_suffix(index) {
            aside.insert(folder.to_owned(), rel);
        }
        aside.insert(stem.to_owned(), rel);
    }
    if aside.is_empty() {
        return;
    }
    let script = |rel: &&String| {
        rel.rsplit_once('.')
            .is_some_and(|(_, e)| endings.contains(&e))
    };
    let mut queue: Vec<String> = sources
        .texts
        .keys()
        .filter(script)
        .filter(|r| !for_tests(r))
        .cloned()
        .collect();
    let mut count = 0;
    while let Some(rel) = queue.pop() {
        let wanted = sources
            .text(&rel)
            .map(|text| named(&rel, text))
            .unwrap_or_default();
        for found in wanted.iter().filter_map(|n| aside.get(n.as_str())) {
            if count == MOST || sources.texts.contains_key(*found) {
                continue;
            }
            if let Some(text) = repo.text(found) {
                count += 1;
                sources.texts.insert((*found).to_owned(), text);
                queue.push((*found).to_owned());
            }
        }
    }
}

/// Files that only set up the tests may import them.
fn for_tests(rel: &str) -> bool {
    let name = rel.rsplit('/').next().unwrap_or(rel);
    ["test", "config.", "setup", "mock", "playwright", "cypress"]
        .iter()
        .any(|w| name.contains(w))
}

/// The folders above a file, the nearest first; the last one is the root.
fn above(rel: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut dir = dir_of(rel);
    loop {
        out.push(if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        });
        if dir.is_empty() {
            return out;
        }
        dir = dir_of(dir);
    }
}

/// What a file in JavaScript or TypeScript imports.
pub(crate) fn named_js(rel: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for word in ["from", "require(", "import"] {
        for (at, _) in text.match_indices(word) {
            let rest = text[at + word.len()..].trim_start_matches([' ', '(']);
            let Some(quote) = rest
                .chars()
                .next()
                .filter(|c| matches!(c, '\'' | '"' | '`'))
            else {
                continue;
            };
            let Some(name) = rest[1..].split(quote).next().filter(|n| n.len() < 200) else {
                continue;
            };
            let bare = [".js", ".ts", ".mjs", ".cjs", ".jsx", ".tsx"]
                .iter()
                .find_map(|e| name.strip_suffix(e));
            let name = bare.unwrap_or(name);
            if name.starts_with('.') {
                out.extend(clean_path(&format!("{}/{name}", dir_of(rel))));
            } else if let Some((_, tail)) = name
                .split_once('/')
                .filter(|(first, _)| matches!(*first, "@" | "~" | "#" | "src"))
            {
                for dir in above(rel) {
                    out.push(format!("{dir}{tail}"));
                    out.push(format!("{dir}src/{tail}"));
                }
            }
        }
    }
    out
}

/// What a file in Python imports.
pub(crate) fn named_py(rel: &str, text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut from = 0;
    for line in text.split_inclusive('\n') {
        let start = from;
        from += line.len();
        let line = line.trim();
        let (module, names) = if let Some(rest) = line.strip_prefix("from ") {
            let Some((module, names)) = rest.split_once(" import") else {
                continue;
            };
            // The names may go on over the next lines.
            let names = match names.trim_start().starts_with('(') {
                true => text[start..]
                    .split_once('(')
                    .and_then(|(_, r)| r.split(')').next())
                    .unwrap_or(""),
                false => names,
            };
            (module, names)
        } else if let Some(rest) = line.strip_prefix("import ") {
            (rest.split([' ', ',']).next().unwrap_or(""), "")
        } else {
            continue;
        };
        let dotted = module.trim().trim_start_matches('.');
        let level = module.trim().len() - dotted.len();
        let path = dotted.replace('.', "/");
        let homes: Vec<String> = match level {
            0 => above(rel)
                .into_iter()
                .flat_map(|d| [format!("{d}src/"), d])
                .collect(),
            _ => above(rel).into_iter().skip(level - 1).take(1).collect(),
        };
        for home in homes {
            let base = format!("{home}{path}");
            let base = base.trim_end_matches('/');
            for name in names
                .split([',', '\n'])
                .filter_map(|n| n.split_whitespace().next())
            {
                out.push(if base.is_empty() {
                    name.to_owned()
                } else {
                    format!("{base}/{name}")
                });
            }
            out.push(base.to_owned());
        }
    }
    out
}
