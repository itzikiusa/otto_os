//! A framework that is used although nothing was found: a person is told, instead
//! of being shown an empty page.

use super::Found;
use crate::NeedsLook;

/// What shows that a program answers requests with a framework.
pub(crate) struct Mark {
    /// Its name for a person.
    pub name: &'static str,
    /// The text that only stands in a program that serves something.
    pub text: &'static str,
    /// The names its operations carry. Empty for one that may serve the routes of
    /// any other: then a single route of the language is enough.
    pub ops: &'static [&'static str],
}

/// Where a framework is used.
pub(crate) struct Use {
    mark: &'static Mark,
    file: String,
    line: u32,
    text: String,
    /// Every file that uses it.
    files: Vec<String>,
}

impl Use {
    pub fn is(&self, name: &str) -> bool {
        self.mark.name == name
    }
}

/// A row of a table of marks.
pub(crate) const fn mark(
    name: &'static str,
    text: &'static str,
    ops: &'static [&'static str],
) -> Mark {
    Mark { name, text, ops }
}

const LONGEST: usize = 120;

fn is_comment(line: &str) -> bool {
    ["//", "#", "*", "/*", "(*"]
        .iter()
        .any(|c| line.starts_with(c))
}

/// Look for the marks in the sources, before they are handed on.
pub(crate) fn uses<'a>(
    sources: impl Iterator<Item = (&'a str, &'a str)>,
    marks: &'static [Mark],
) -> Vec<Use> {
    let mut out: Vec<Use> = Vec::new();
    for (file, source) in sources {
        for mark in marks {
            if !source.contains(mark.text) {
                continue;
            }
            let mut lines = (1..).zip(source.lines().map(str::trim));
            let found = lines.find(|(_, l)| l.contains(mark.text) && !is_comment(l));
            let Some((line, text)) = found else { continue };
            match out.iter_mut().find(|u| u.mark.text == mark.text) {
                Some(known) => known.files.push(file.to_owned()),
                None => out.push(Use {
                    mark,
                    file: file.to_owned(),
                    line,
                    text: text.chars().take(LONGEST).collect(),
                    files: vec![file.to_owned()],
                }),
            }
        }
    }
    out
}

/// Say where a framework is used of which neither a route nor a place to look at
/// was found.
pub(crate) fn tell(found: &mut Found, uses: Vec<Use>) {
    for one in uses {
        let host = one.mark.ops.is_empty();
        let has = |name: &str| one.mark.ops.contains(&name);
        let routes = found.ops.iter().any(|o| host || has(&o.framework));
        let looks = found
            .needs_look
            .iter()
            .any(|n| host || one.files.contains(&n.file));
        if routes || looks {
            continue;
        }
        found.needs_look.push(NeedsLook {
            file: one.file,
            line: one.line,
            text: one.text,
            reason: format!(
                "{} is used here, but no routes were found in the code that was read.",
                one.mark.name
            ),
        });
    }
}
