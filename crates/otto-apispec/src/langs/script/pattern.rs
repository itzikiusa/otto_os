//! Regular expressions of JavaScript and Python, tried on a text.

/// How much work one trial may be.
const MAX_STEPS: u32 = 20_000;
/// Groups inside each other, and the text a pattern is tried on.
const MAX_NESTING: usize = 50;
const MAX_TEXT: usize = 5_000;

/// How deep the parentheses of a pattern are nested.
fn nested(pattern: &[char]) -> usize {
    let mut deepest = 0;
    let mut now = 0usize;
    for c in pattern {
        match c {
            '(' => now += 1,
            ')' => now = now.saturating_sub(1),
            _ => {}
        }
        deepest = deepest.max(now);
    }
    deepest
}

enum Node {
    Char(char),
    Any,
    Set(Vec<(char, char)>, bool),
    Start,
    End,
    Edge(bool),
    /// The number of the group, when its text is kept.
    Group(Vec<Vec<Node>>, Option<usize>),
    /// Text that has to follow, or must not, without being taken.
    Ahead(Vec<Vec<Node>>, bool),
    /// The least and the most, and whether as little as possible is taken.
    Repeat(Box<Node>, u32, u32, bool),
}

/// A pattern that was read.
pub(crate) struct Pattern {
    ways: Vec<Vec<Node>>,
    groups: usize,
    /// The names of groups and their numbers.
    names: Vec<(String, usize)>,
    any_case: bool,
}

/// One place a pattern fits.
pub(crate) struct Match {
    pub start: usize,
    pub end: usize,
    pub whole: String,
    pub groups: Vec<Option<String>>,
    pub names: Vec<(String, usize)>,
}

impl Pattern {
    /// None when the pattern uses what is not read here.
    pub fn read(pattern: &str, flags: &str) -> Option<Pattern> {
        let chars: Vec<char> = pattern.chars().collect();
        if nested(&chars) > MAX_NESTING {
            return None;
        }
        let mut read = Read {
            chars,
            at: 0,
            groups: 0,
            names: Vec::new(),
        };
        let ways = read.ways()?;
        if read.at < read.chars.len() {
            return None;
        }
        Some(Pattern {
            ways,
            groups: read.groups,
            names: read.names,
            any_case: flags.contains('i'),
        })
    }

    /// The places the pattern fits, from left to right.
    pub fn places(&self, text: &str, most: usize) -> Option<Vec<Match>> {
        if text.len() > MAX_TEXT {
            return None;
        }
        let text: Vec<char> = text.chars().collect();
        let plain = |c: &char| c.to_lowercase().next().unwrap_or(*c);
        let seen: Vec<char> = if self.any_case {
            text.iter().map(plain).collect()
        } else {
            text.clone()
        };
        let mut run = Run {
            text: &seen,
            steps: 0,
            kept: vec![None; self.groups],
            any_case: self.any_case,
        };
        let mut out = Vec::new();
        let mut from = 0;
        while from <= text.len() && out.len() < most {
            run.kept.iter_mut().for_each(|k| *k = None);
            let mut end = None;
            for way in &self.ways {
                if run.all(way, 0, from, &mut |_, at| {
                    end = Some(at);
                    true
                }) {
                    break;
                }
            }
            if run.steps > MAX_STEPS {
                return None;
            }
            let Some(end) = end else {
                from += 1;
                continue;
            };
            let part = |(a, b): (usize, usize)| text[a..b].iter().collect::<String>();
            out.push(Match {
                start: from,
                end,
                whole: part((from, end)),
                groups: run.kept.iter().map(|k| k.map(part)).collect(),
                names: self.names.clone(),
            });
            from = end.max(from + 1);
        }
        Some(out)
    }

    /// The text with something else in the places the pattern fits.
    pub fn replaced(
        &self,
        text: &str,
        most: usize,
        mut with: impl FnMut(&Match) -> Option<String>,
    ) -> Option<String> {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut at = 0;
        for one in self.places(text, most)? {
            out.extend(&chars[at..one.start]);
            out.push_str(&with(&one)?);
            if out.len() > 4 * MAX_TEXT {
                return None;
            }
            at = one.end;
        }
        out.extend(&chars[at..]);
        Some(out)
    }
}

/// $1, $& and $<name> of JavaScript in the text that is put in.
pub(crate) fn filled(to: &str, one: &Match) -> String {
    let chars: Vec<char> = to.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    while at < chars.len() {
        let next = chars.get(at + 1).copied();
        match (chars[at], next) {
            ('$', Some('$')) => out.push('$'),
            ('$', Some('&')) => out.push_str(&one.whole),
            ('$', Some(d))
                if d.is_ascii_digit()
                    && d != '0'
                    && (d as usize - '0' as usize) <= one.groups.len() =>
            {
                out.push_str(
                    one.groups[d as usize - '1' as usize]
                        .as_deref()
                        .unwrap_or(""),
                );
            }
            ('$', Some('<')) if chars[at..].contains(&'>') => {
                let name: String = chars[at + 2..].iter().take_while(|c| **c != '>').collect();
                let found = one.names.iter().find(|(n, _)| *n == name);
                out.push_str(
                    found
                        .and_then(|(_, i)| one.groups[*i].as_deref())
                        .unwrap_or(""),
                );
                at += name.chars().count() + 3;
                continue;
            }
            (c, _) => {
                out.push(c);
                at += 1;
                continue;
            }
        }
        at += 2;
    }
    out
}

/// \1 and \g<name> of Python in the text that is put in.
pub(crate) fn filled_python(to: &str, one: &Match) -> Option<String> {
    let chars: Vec<char> = to.chars().collect();
    let mut out = String::new();
    let mut at = 0;
    let part = |i: usize| match i {
        0 => Some(one.whole.clone()),
        i => one.groups.get(i - 1).map(|g| g.clone().unwrap_or_default()),
    };
    while at < chars.len() {
        if chars[at] != '\\' {
            out.push(chars[at]);
            at += 1;
            continue;
        }
        let next = *chars.get(at + 1)?;
        if next.is_ascii_digit() {
            out.push_str(&part(next as usize - '0' as usize)?);
            at += 2;
        } else if next == 'g' && chars.get(at + 2) == Some(&'<') {
            let name: String = chars[at + 3..].iter().take_while(|c| **c != '>').collect();
            let number = name.parse().ok().or_else(|| {
                one.names
                    .iter()
                    .find(|(n, _)| *n == name)
                    .map(|(_, i)| i + 1)
            })?;
            out.push_str(&part(number)?);
            at += name.chars().count() + 4;
        } else {
            out.push(plain(next));
            at += 2;
        }
    }
    Some(out)
}

/// Whether the pattern is found in the text. None when the pattern uses what
/// is not read here.
pub(crate) fn found(pattern: &str, text: &str) -> Option<bool> {
    Some(!Pattern::read(pattern, "")?.places(text, 1)?.is_empty())
}

struct Read {
    chars: Vec<char>,
    at: usize,
    groups: usize,
    names: Vec<(String, usize)>,
}

impl Read {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn take(&mut self, wanted: &str) -> bool {
        let end = self.at + wanted.chars().count();
        let same = self
            .chars
            .get(self.at..end)
            .is_some_and(|c| c.iter().copied().eq(wanted.chars()));
        if same {
            self.at = end;
        }
        same
    }

    fn ways(&mut self) -> Option<Vec<Vec<Node>>> {
        let mut out = vec![Vec::new()];
        while let Some(c) = self.peek() {
            if c == ')' {
                break;
            }
            self.at += 1;
            if c == '|' {
                out.push(Vec::new());
                continue;
            }
            let node = self.node(c)?;
            let node = self.repeated(node)?;
            out.last_mut()?.push(node);
        }
        Some(out)
    }

    fn node(&mut self, c: char) -> Option<Node> {
        Some(match c {
            '.' => Node::Any,
            '^' => Node::Start,
            '$' => Node::End,
            '[' => self.set()?,
            '(' => {
                let ahead = if self.take("?=") {
                    Some(true)
                } else if self.take("?!") {
                    Some(false)
                } else {
                    None
                };
                let mut number = None;
                if ahead.is_none() && !self.take("?:") {
                    number = Some(self.groups);
                    self.groups += 1;
                    if self.take("?") {
                        // Only a name may follow: (?<year>...), (?P<year>...)
                        self.take("P");
                        if !self.take("<") || matches!(self.peek(), Some('=' | '!')) {
                            return None;
                        }
                        let mut name = String::new();
                        while self.peek()? != '>' {
                            name.push(self.peek()?);
                            self.at += 1;
                        }
                        self.at += 1;
                        self.names.push((name, self.groups - 1));
                    }
                }
                let inner = self.ways()?;
                if !self.take(")") {
                    return None;
                }
                match ahead {
                    Some(wanted) => Node::Ahead(inner, wanted),
                    None => Node::Group(inner, number),
                }
            }
            '\\' => {
                let next = self.peek()?;
                self.at += 1;
                match next {
                    'b' => Node::Edge(true),
                    'B' => Node::Edge(false),
                    '1'..='9' | 'k' | 'p' | 'P' | 'u' | 'x' | 'c' => return None,
                    other => match class(other) {
                        Some((set, not)) => Node::Set(set, not),
                        None => Node::Char(plain(other)),
                    },
                }
            }
            '*' | '+' | '?' => return None,
            other => Node::Char(other),
        })
    }

    fn repeated(&mut self, node: Node) -> Option<Node> {
        let (low, high) = match self.peek() {
            Some('*') => (0, u32::MAX),
            Some('+') => (1, u32::MAX),
            Some('?') => (0, 1),
            Some('{') => {
                let rest: String = self.chars[self.at + 1..]
                    .iter()
                    .take_while(|c| **c != '}')
                    .collect();
                let (low, high) = match rest.split_once(',') {
                    Some((low, "")) => (low.parse().ok()?, u32::MAX),
                    Some((low, high)) => (low.parse().ok()?, high.parse().ok()?),
                    None => {
                        let n = rest.parse().ok()?;
                        (n, n)
                    }
                };
                self.at += rest.chars().count() + 1;
                (low, high)
            }
            _ => return Some(node),
        };
        self.at += 1;
        let little = self.take("?");
        Some(Node::Repeat(Box::new(node), low, high, little))
    }

    fn set(&mut self) -> Option<Node> {
        let not = self.take("^");
        let mut out = Vec::new();
        loop {
            let c = self.peek()?;
            self.at += 1;
            let mut from = c;
            match c {
                ']' => break,
                '\\' => {
                    let next = self.peek()?;
                    self.at += 1;
                    if let Some((set, inverted)) = class(next) {
                        if inverted {
                            return None;
                        }
                        out.extend(set);
                        continue;
                    }
                    from = plain(next);
                }
                _ => {}
            }
            let range =
                self.peek() == Some('-') && self.chars.get(self.at + 1).is_some_and(|c| *c != ']');
            if range {
                self.at += 1;
                let mut to = self.peek()?;
                self.at += 1;
                if to == '\\' {
                    to = plain(self.peek()?);
                    self.at += 1;
                }
                out.push((from, to));
            } else {
                out.push((from, from));
            }
        }
        Some(Node::Set(out, not))
    }
}

fn plain(c: char) -> char {
    match c {
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        other => other,
    }
}

/// \d, \w and \s, and whether everything else is meant.
fn class(c: char) -> Option<(Vec<(char, char)>, bool)> {
    let set = match c.to_ascii_lowercase() {
        'd' => vec![('0', '9')],
        'w' => vec![('0', '9'), ('a', 'z'), ('A', 'Z'), ('_', '_')],
        's' => vec![(' ', ' '), ('\t', '\r')],
        _ => return None,
    };
    Some((set, c.is_ascii_uppercase()))
}

struct Run<'a> {
    text: &'a [char],
    steps: u32,
    /// What the groups took so far.
    kept: Vec<Option<(usize, usize)>>,
    any_case: bool,
}

type Then<'t> = &'t mut dyn FnMut(&mut Run, usize) -> bool;

impl Run<'_> {
    /// Match the nodes from one on, then whatever comes after them.
    fn all(&mut self, nodes: &[Node], from: usize, at: usize, then: Then) -> bool {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return false;
        }
        match nodes.get(from) {
            None => then(self, at),
            Some(node) => self.one(node, at, &mut |run, end| {
                run.all(nodes, from + 1, end, then)
            }),
        }
    }

    fn one(&mut self, node: &Node, at: usize, then: Then) -> bool {
        let here = self.text.get(at).copied();
        match node {
            Node::Char(c) if self.any_case => here == c.to_lowercase().next() && then(self, at + 1),
            Node::Char(c) => here == Some(*c) && then(self, at + 1),
            Node::Any => here.is_some_and(|c| c != '\n') && then(self, at + 1),
            Node::Set(set, not) => {
                let inside = |c: char| set.iter().any(|(a, b)| (*a..=*b).contains(&c));
                here.is_some_and(|c| {
                    (inside(c) || self.any_case && inside(c.to_ascii_uppercase())) != *not
                }) && then(self, at + 1)
            }
            Node::Start => at == 0 && then(self, at),
            Node::End => at == self.text.len() && then(self, at),
            Node::Edge(wanted) => {
                let word =
                    |c: Option<&char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_');
                let before = at.checked_sub(1).and_then(|i| self.text.get(i));
                (word(before) != word(self.text.get(at))) == *wanted && then(self, at)
            }
            Node::Group(ways, None) => ways.iter().any(|way| self.all(way, 0, at, then)),
            Node::Group(ways, Some(number)) => ways.iter().any(|way| {
                self.all(way, 0, at, &mut |run, end| {
                    let before = run.kept[*number].replace((at, end));
                    let fits = then(run, end);
                    if !fits {
                        run.kept[*number] = before;
                    }
                    fits
                })
            }),
            Node::Ahead(ways, wanted) => {
                let there = ways
                    .iter()
                    .any(|way| self.all(way, 0, at, &mut |_, _| true));
                there == *wanted && then(self, at)
            }
            Node::Repeat(inner, low, high, little) => {
                self.many(inner, (*low, *high, *little), at, then)
            }
        }
    }

    fn many(
        &mut self,
        inner: &Node,
        (low, high, little): (u32, u32, bool),
        at: usize,
        then: Then,
    ) -> bool {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return false;
        }
        if little && low == 0 && then(self, at) {
            return true;
        }
        if high > 0 {
            let more = self.one(inner, at, &mut |run, end| {
                // Taking nothing again and again would never end.
                end > at && {
                    let left = if high == u32::MAX { high } else { high - 1 };
                    run.many(inner, (low.saturating_sub(1), left, little), end, then)
                }
            });
            if more {
                return true;
            }
        }
        !little && low == 0 && then(self, at)
    }
}

#[cfg(test)]
mod tests {
    use super::{filled, filled_python, found, Pattern};

    #[test]
    fn patterns_are_tried_on_a_text() {
        for (pattern, text, wanted) in [
            (r"^\/api\/(staff|owner)(\/|$)", "/api/staff/rota", true),
            (r"^\/api\/(staff|owner)(\/|$)", "/api/staffing", false),
            (r"^/v\d+/", "/v12/boats", true),
            (r"\.(png|jpe?g)$", "/a/b.jpg", true),
            (r"^/(?!health|_next).*", "/health", false),
            (r"^/(?!health|_next).*", "/boats", true),
            (r"^Bearer\s+(.+)$", "Bearer abc", true),
            (r"[^a-z0-9-]", "abc-9", false),
            (r"^(a{2,3})b", "aaab", true),
            (r"^(a*)*$", "aaaa!", false),
            (r"\bpool\b", "/pool/x", true),
        ] {
            assert_eq!(found(pattern, text), Some(wanted), "{pattern} on {text}");
        }
        assert_eq!(found(r"(\w)\1", "aa"), None);
    }

    #[test]
    fn places_are_replaced() {
        for (pattern, flags, text, to, wanted) in [
            (
                r"\[(\w+)\]",
                "g",
                "/boats/[id]/crew/[no]",
                ":$1",
                "/boats/:id/crew/:no",
            ),
            (r"\/+", "g", "/rest//boats/", "/", "/rest/boats/"),
            (r"\/$", "", "/rest/boats/", "", "/rest/boats"),
            (
                r"(?<a>\w+)-(\w+)",
                "",
                "left-right",
                "$2-$<a>",
                "right-left",
            ),
            (r"^PIER", "i", "pier/two", "x", "x/two"),
            (r"<.+?>", "g", "<a>b<c>", "", "b"),
        ] {
            let most = if flags.contains('g') { 100 } else { 1 };
            let made = Pattern::read(pattern, flags)
                .unwrap()
                .replaced(text, most, |m| Some(filled(to, m)));
            assert_eq!(made.as_deref(), Some(wanted), "{pattern}");
        }
        let made = Pattern::read(r"<(?:(\w+):)?(?P<name>\w+)>", "")
            .unwrap()
            .replaced("/a/<int:id>/<b>", 100, |m| filled_python(r"{\g<name>}", m));
        assert_eq!(made.as_deref(), Some("/a/{id}/{b}"));
    }
}
