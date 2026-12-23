//! Regular expressions of JavaScript, tried on a text.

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
    Group(Vec<Vec<Node>>),
    /// Text that has to follow, or must not, without being taken.
    Ahead(Vec<Vec<Node>>, bool),
    Repeat(Box<Node>, u32, u32),
}

/// Whether the pattern is found in the text. None when the pattern uses what
/// is not read here.
pub(super) fn found(pattern: &str, text: &str) -> Option<bool> {
    let chars: Vec<char> = pattern.chars().collect();
    if nested(&chars) > MAX_NESTING || text.len() > MAX_TEXT {
        return None;
    }
    let mut read = Read { chars, at: 0 };
    let ways = read.ways()?;
    if read.at < read.chars.len() {
        return None;
    }
    let text: Vec<char> = text.chars().collect();
    let mut run = Run {
        text: &text,
        steps: 0,
    };
    for start in 0..=text.len() {
        for way in &ways {
            if run.all(way, 0, start, &mut |_, _| true) {
                return Some(true);
            }
        }
        if run.steps > MAX_STEPS {
            return None;
        }
    }
    Some(false)
}

struct Read {
    chars: Vec<char>,
    at: usize,
}

impl Read {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn take(&mut self, wanted: &str) -> bool {
        let end = self.at + wanted.chars().count();
        let same = self.chars.get(self.at..end).is_some_and(|c| c.iter().copied().eq(wanted.chars()));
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
                if ahead.is_none() && !self.take("?:") && self.take("?") {
                    // Only a name may follow: (?<year>...)
                    if !self.take("<") || matches!(self.peek(), Some('=' | '!')) {
                        return None;
                    }
                    while self.peek()? != '>' {
                        self.at += 1;
                    }
                    self.at += 1;
                }
                let inner = self.ways()?;
                if !self.take(")") {
                    return None;
                }
                match ahead {
                    Some(wanted) => Node::Ahead(inner, wanted),
                    None => Node::Group(inner),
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
                let rest: String = self.chars[self.at + 1..].iter().take_while(|c| **c != '}').collect();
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
        // Whether as little as possible is taken makes no difference here.
        self.take("?");
        Some(Node::Repeat(Box::new(node), low, high))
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
            let range = self.peek() == Some('-') && self.chars.get(self.at + 1).is_some_and(|c| *c != ']');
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
            Some(node) => self.one(node, at, &mut |run, end| run.all(nodes, from + 1, end, then)),
        }
    }

    fn one(&mut self, node: &Node, at: usize, then: Then) -> bool {
        let here = self.text.get(at).copied();
        match node {
            Node::Char(c) => here == Some(*c) && then(self, at + 1),
            Node::Any => here.is_some_and(|c| c != '\n') && then(self, at + 1),
            Node::Set(set, not) => {
                here.is_some_and(|c| set.iter().any(|(a, b)| (*a..=*b).contains(&c)) != *not)
                    && then(self, at + 1)
            }
            Node::Start => at == 0 && then(self, at),
            Node::End => at == self.text.len() && then(self, at),
            Node::Edge(wanted) => {
                let word = |c: Option<&char>| c.is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_');
                let before = at.checked_sub(1).and_then(|i| self.text.get(i));
                (word(before) != word(self.text.get(at))) == *wanted && then(self, at)
            }
            Node::Group(ways) => ways.iter().any(|way| self.all(way, 0, at, then)),
            Node::Ahead(ways, wanted) => {
                let there = ways.iter().any(|way| self.all(way, 0, at, &mut |_, _| true));
                there == *wanted && then(self, at)
            }
            Node::Repeat(inner, low, high) => self.many(inner, *low, *high, at, then),
        }
    }

    fn many(&mut self, inner: &Node, low: u32, high: u32, at: usize, then: Then) -> bool {
        self.steps += 1;
        if self.steps > MAX_STEPS {
            return false;
        }
        if high > 0 {
            let more = self.one(inner, at, &mut |run, end| {
                // Taking nothing again and again would never end.
                end > at && run.many(inner, low.saturating_sub(1), high.saturating_sub(1), end, then)
            });
            if more {
                return true;
            }
        }
        low == 0 && then(self, at)
    }
}

#[cfg(test)]
mod tests {
    use super::found;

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
}
