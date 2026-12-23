//! Files that can end up outside the folder they belong in (CWE-22), found from the shape of the
//! check itself: no outside input has to be traced, because the check exists to stop it.

use tree_sitter::Node;

use super::eval::SinkObservation;
use super::polyglot::{PolyEvaluator, PolyLang};

fn is_word(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '_' | '$' | '.')
}

/// `text` holds `name` as a whole name.
fn mentions(text: &str, name: &str) -> bool {
    text.match_indices(name).any(|(at, _)| {
        !text[..at].ends_with(is_word)
            && !text[at + name.len()..].starts_with(|c: char| c.is_alphanumeric() || c == '_')
    })
}

fn is_path_name(name: &str) -> bool {
    !name.is_empty()
        && name.chars().all(is_word)
        && !name.starts_with(|c: char| c.is_ascii_digit() || c == '.')
}

/// The text between `open` and its closing parenthesis, split at top-level commas.
fn arguments(rest: &str) -> Vec<&str> {
    let mut depth = 0i32;
    let mut from = 0;
    let mut all = Vec::new();
    for (at, c) in rest.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' if depth == 0 => {
                all.push(rest[from..at].trim());
                break;
            }
            ')' | ']' | '}' => depth -= 1,
            ',' if depth == 0 => {
                all.push(rest[from..at].trim());
                from = at + 1;
            }
            _ => {}
        }
    }
    all
}

/// What the last assignment to `name` in `text` puts there.
fn assigned<'t>(text: &'t str, name: &str) -> Option<&'t str> {
    text.lines().rev().find_map(|line| {
        let (left, right) = line.split_once(":=").or_else(|| line.split_once('='))?;
        let left = left.trim();
        let left = ["const ", "let ", "var "]
            .iter()
            .find_map(|k| left.strip_prefix(k))
            .unwrap_or(left);
        let first = left.split([',', ':']).next().unwrap_or("").trim();
        (first == name && !right.starts_with('=')).then(|| right.trim().trim_end_matches(';'))
    })
}

/// `(value, prefix)` of a prefix check on the line.
fn prefix_check(line: &str, go: bool) -> Option<(&str, &str)> {
    if go {
        let args = arguments(line.split_once("strings.HasPrefix(")?.1);
        return (args.len() == 2).then(|| (args[0], args[1]));
    }
    let (left, right) = line
        .split_once(".startsWith(")
        .or_else(|| line.split_once(".indexOf("))?;
    let value = left.rsplit(|c: char| !is_word(c)).next()?;
    let args = arguments(right);
    let index = line.contains(".indexOf(");
    let at_start = !index
        || right.split_once(')').is_some_and(|(_, r)| {
            matches!(
                r.trim_start_matches([' ', '=', '!']).chars().next(),
                Some('0')
            )
        });
    (args.len() == 1 && at_start).then(|| (value, args[0]))
}

/// The first folder given to the join that makes `value`.
fn joined_folder(value: &str, go: bool) -> Option<&str> {
    let joins: &[&str] = if go {
        &["filepath.Join("]
    } else {
        &["path.join(", "path.resolve("]
    };
    joins.iter().find_map(|join| {
        let args = arguments(value.split_once(join)?.1);
        (args.len() > 1).then(|| args[0])
    })
}

impl<'a> PolyEvaluator<'a> {
    pub(super) fn check_folder_escapes(&mut self, node: Node<'a>) {
        let found = match self.lang {
            PolyLang::Rust => self.unchecked_archive_join().map(|at| {
                (
                    at,
                    "otto.verifier.rust.archive-entry-path",
                    "A name from an archive is joined to the target folder without a check; `../` or an absolute name writes elsewhere.",
                )
            }),
            PolyLang::Go => self.open_prefix_check(true).map(|at| {
                (
                    at,
                    "otto.verifier.go.partial-path-check",
                    "The path check compares text without a closing separator, so `/data/files-old` passes for `/data/files`.",
                )
            }),
            _ if self.is_js() => self.open_prefix_check(false).map(|at| {
                (
                    at,
                    "otto.verifier.js.partial-path-check",
                    "The path check compares text without a closing separator, so `/data/files-old` passes for `/data/files`.",
                )
            }),
            _ => None,
        };
        if let Some((offset, rule_id, message)) = found {
            self.analysis.detected_sinks.push(SinkObservation {
                line: self.line_of(node) + offset as u64,
                cwe: "CWE-22",
                rule_id,
                message,
            });
        }
    }

    /// `p = join(folder, name); if (!p.startsWith(folder)) …` where the folder never gets a
    /// separator at its end.
    fn open_prefix_check(&self, go: bool) -> Option<usize> {
        let text = self.fn_text;
        if text.contains("path.relative(") || text.contains("filepath.Rel(") {
            return None;
        }
        text.lines().enumerate().find_map(|(offset, line)| {
            let code = line.split(" //").next().unwrap_or("");
            let (value, prefix) = prefix_check(code, go)?;
            if !is_path_name(value) || !is_path_name(prefix) {
                return None;
            }
            let before: String = text.split_inclusive('\n').take(offset).collect();
            let folder = joined_folder(assigned(&before, value)?, go)?;
            // `Clean` and `resolve` cut a separator at the end. Without them there may be one.
            let made = assigned(&before, prefix)?;
            let cut = ["Clean(", "Abs(", "resolve("]
                .iter()
                .any(|c| made.contains(c));
            let same = cut && (prefix == folder || mentions(made, folder));
            let closed = |t: &str| {
                let t = t.to_ascii_lowercase();
                ["sep", "'/'", "\"/\"", "slash", "`"]
                    .iter()
                    .any(|s| t.contains(s))
            };
            // A separator, or one more look at the character after the folder, anywhere nearby.
            let closed_later = [prefix, value, folder].iter().any(|n| {
                text.lines().any(|l| {
                    l != line
                        && mentions(l, n)
                        && (l.contains(&format!("{n} +"))
                            || l.contains(&format!("{n}+"))
                            || l.contains(&format!("[{n}.length]"))
                            || l.contains(&format!("[len({n})")))
                }) || text.contains(&format!("${{{n}}}"))
                    || text.contains(&format!("HasSuffix({n}"))
                    || text.contains(&format!("{n}.endsWith("))
            });
            (same && !closed(made) && !closed_later).then_some(offset)
        })
    }

    /// `folder.join(entry.name())` in code that unpacks an archive, with no look at the name's parts.
    fn unchecked_archive_join(&self) -> Option<usize> {
        let text = self.fn_text;
        let lower = text.to_ascii_lowercase();
        let unpacks = [
            "archiveentry",
            "archivereader",
            "ziparchive",
            "tar::archive",
            "for_each_entries(",
        ]
        .iter()
        .any(|w| lower.contains(w));
        let checks = [
            "enclosed_name",
            "component",
            "\"..\"",
            "parentdir",
            "canonicalize",
            "starts_with(",
            "strip_prefix(",
            "safe",
            "sanitiz",
            "valid",
            "normaliz",
            "file_name()",
        ]
        .iter()
        .any(|w| lower.contains(w));
        if !unpacks || checks {
            return None;
        }
        text.lines().enumerate().find_map(|(offset, line)| {
            let code = line.split("//").next().unwrap_or("");
            let (left, right) = code.split_once(".join(")?;
            let (target, _) = left.trim().strip_prefix("let ")?.split_once('=')?;
            let target = target.trim().trim_start_matches("mut ");
            let name = arguments(right).first()?.trim_start_matches('&').to_owned();
            let entry = [".name()", ".path()?", ".path().unwrap()", ".mangled_name()"]
                .iter()
                .take(3)
                .find_map(|m| name.strip_suffix(m))?;
            let used = text
                .split_inclusive('\n')
                .skip(offset + 1)
                .any(|l| mentions(l, target));
            (is_path_name(entry) && used).then_some(offset)
        })
    }
}
