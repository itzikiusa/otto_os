//! Files found by a pattern, as projects do that load a folder of routes.

use super::Sources;

/// Files a pattern gives at most, and forms its brackets can have.
const MOST_FILES: usize = 2_000;
const MOST_FORMS: usize = 64;

impl Sources {
    /// The files a pattern stands for, both from the root of the repository.
    /// None when the pattern has parts that are not read here.
    pub fn matching(&self, pattern: &str) -> Option<Vec<String>> {
        let mut rules = Vec::new();
        for form in forms(pattern)? {
            rules.push(form.chars().collect::<Vec<char>>());
        }
        Some(
            self.paths
                .iter()
                .filter(|p| {
                    let text: Vec<char> = p.chars().collect();
                    rules.iter().any(|rule| fits(rule, &text, &mut 20_000))
                })
                .take(MOST_FILES)
                .cloned()
                .collect(),
        )
    }

    /// The folders a pattern stands for.
    pub fn folders_matching(&self, pattern: &str) -> Option<Vec<String>> {
        let rules: Vec<Vec<char>> = forms(pattern)?
            .iter()
            .map(|f| f.chars().collect())
            .collect();
        let mut seen = std::collections::BTreeSet::new();
        for path in &self.paths {
            let mut dir = path.as_str();
            while let Some((above, _)) = dir.rsplit_once('/') {
                if !seen.insert(above) {
                    break;
                }
                dir = above;
            }
        }
        let fitting = seen.into_iter().filter(|dir| {
            let text: Vec<char> = dir.chars().collect();
            rules.iter().any(|rule| fits(rule, &text, &mut 20_000))
        });
        Some(fitting.take(MOST_FILES).map(str::to_owned).collect())
    }

    /// Everything below a folder, the files and the folders between.
    pub fn below(&self, dir: &str) -> Vec<String> {
        let start = if dir.is_empty() {
            String::new()
        } else {
            format!("{dir}/")
        };
        self.paths
            .range(start.clone()..)
            .take_while(|p| p.starts_with(&start))
            .take(MOST_FILES)
            .cloned()
            .collect()
    }
}

/// {a,b}, @(a|b) and +(a|b) written out.
fn forms(pattern: &str) -> Option<Vec<String>> {
    let mut open = vec![pattern.to_owned()];
    let mut done = Vec::new();
    while let Some(text) = open.pop() {
        if done.len() + open.len() > MOST_FORMS {
            return None;
        }
        let Some((start, close, split, from)) = first_choice(&text) else {
            done.push(text);
            continue;
        };
        if text[..start].ends_with('!') {
            return None;
        }
        let end = matching_end(&text, from, close)?;
        for part in choices(&text[from..end], split) {
            open.push(format!("{}{part}{}", &text[..start], &text[end + 1..]));
        }
    }
    Some(done)
}

/// Where the first choice begins, how it ends and what its parts are split at.
fn first_choice(text: &str) -> Option<(usize, char, char, usize)> {
    text.char_indices().find_map(|(at, c)| match c {
        '{' => Some((at, '}', ',', at + 1)),
        '(' => {
            let marked = text[..at].ends_with(['@', '+', '?', '*']);
            Some((if marked { at - 1 } else { at }, ')', '|', at + 1))
        }
        _ => None,
    })
}

fn matching_end(text: &str, from: usize, close: char) -> Option<usize> {
    let open = if close == '}' { '{' } else { '(' };
    let mut depth = 1;
    for (at, c) in text[from..].char_indices() {
        if c == open {
            depth += 1;
        } else if c == close {
            depth -= 1;
            if depth == 0 {
                return Some(from + at);
            }
        }
    }
    None
}

fn choices(text: &str, split: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut depth = 0;
    for c in text.chars() {
        match c {
            '{' | '(' => depth += 1,
            '}' | ')' => depth -= 1,
            c if c == split && depth == 0 => {
                out.push(String::new());
                continue;
            }
            _ => {}
        }
        if let Some(last) = out.last_mut() {
            last.push(c);
        }
    }
    out
}

/// Whether a path fits, with a limit for the work.
fn fits(rule: &[char], text: &[char], steps: &mut u32) -> bool {
    if *steps == 0 {
        return false;
    }
    *steps -= 1;
    match rule {
        [] => text.is_empty(),
        ['*', '*', '/', rest @ ..] => {
            fits(rest, text, steps)
                || text
                    .iter()
                    .enumerate()
                    .any(|(i, c)| *c == '/' && fits(rest, &text[i + 1..], steps))
        }
        ['*', '*', rest @ ..] => (0..=text.len()).any(|i| fits(rest, &text[i..], steps)),
        ['*', rest @ ..] => {
            let room = text.iter().position(|c| *c == '/').unwrap_or(text.len());
            (0..=room).any(|i| fits(rest, &text[i..], steps))
        }
        ['?', rest @ ..] => {
            text.first().is_some_and(|c| *c != '/') && fits(rest, &text[1..], steps)
        }
        ['[', rest @ ..] => {
            let (Some(end), Some(c)) = (rest.iter().position(|c| *c == ']'), text.first()) else {
                return false;
            };
            let set = &rest[..end];
            let (not, set) = match set {
                ['!' | '^', set @ ..] => (true, set),
                set => (false, set),
            };
            let inside = set.contains(c)
                || set
                    .windows(3)
                    .any(|w| w[1] == '-' && (w[0]..=w[2]).contains(c));
            inside != not && fits(&rest[end + 1..], &text[1..], steps)
        }
        [c, rest @ ..] => text.first() == Some(c) && fits(rest, &text[1..], steps),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn patterns_find_files() {
        let paths = [
            "src/a/a.route.ts",
            "src/b.route.js",
            "src/b.js",
            "src/c/d/e.route.ts",
            "x/.keep",
        ];
        let sources = Sources {
            texts: std::collections::BTreeMap::new(),
            paths: paths.iter().map(|p| (*p).to_owned()).collect(),
        };
        let found = |pattern: &str| sources.matching(pattern).unwrap();
        assert_eq!(
            found("src/**/*.route.ts"),
            ["src/a/a.route.ts", "src/c/d/e.route.ts"]
        );
        assert_eq!(found("src/*.{js,ts}"), ["src/b.js", "src/b.route.js"]);
        assert_eq!(found("**/*.route.+(js|ts)").len(), 3);
        assert_eq!(found("src/[a-b].js"), ["src/b.js"]);
        assert!(sources.matching("src/!(b).js").is_none());
        assert_eq!(sources.below("src/c"), ["src/c/d/e.route.ts"]);
    }
}
