//! Checks on regular expressions known at scan time: does one input make a backtracking engine
//! try exponentially many ways, and does an HTML filter miss a spelling browsers accept.
//!
//! The pattern becomes an automaton with one state per character class. Two different ways to run
//! a loop over the same text double the work with each repeat. That only hurts when the whole
//! match can still fail, so a finding also needs a concrete failing input. Anything not
//! understood (conditionals, atomic groups, huge patterns) gives no finding.

use std::collections::{HashMap, HashSet, VecDeque};

const MAX_STATES: usize = 700;
const MAX_REPEAT_COPIES: u32 = 30;
const MAX_PATH_STEPS: usize = 4_000;
const MAX_PRODUCT_EDGES: usize = 400_000;
const MAX_CANDIDATES: usize = 24;
const MAX_VARIANTS: usize = 10;
const MAX_CHAR: u32 = 0x10_FFFF;

/// Sorted, merged, inclusive character ranges.
type Set = Vec<(u32, u32)>;

#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Flags {
    pub(crate) ignore_case: bool,
    pub(crate) dot_all: bool,
    pub(crate) multi_line: bool,
    pub(crate) verbose: bool,
}

#[derive(Debug, Clone)]
enum Re {
    Empty,
    Set(Set),
    Cat(Vec<Re>),
    Alt(Vec<Re>),
    Repeat(Box<Re>, u32, Option<u32>),
    Start,
    End,
    WordEdge(bool),
    /// Lookahead; true when negated.
    Ahead(bool, Box<Re>),
}

fn normalize(mut set: Set) -> Set {
    set.sort_unstable();
    let mut out: Set = Vec::with_capacity(set.len());
    for (a, b) in set {
        match out.last_mut() {
            Some(last) if a <= last.1.saturating_add(1) => last.1 = last.1.max(b),
            _ => out.push((a, b)),
        }
    }
    out
}

fn negate(set: &Set) -> Set {
    let mut out = Vec::new();
    let mut next = 0;
    for &(a, b) in set {
        if a > next {
            out.push((next, a - 1));
        }
        next = b + 1;
    }
    if next <= MAX_CHAR {
        out.push((next, MAX_CHAR));
    }
    out
}

fn intersect(a: &Set, b: &Set) -> Set {
    let mut out = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < a.len() && j < b.len() {
        let lo = a[i].0.max(b[j].0);
        let hi = a[i].1.min(b[j].1);
        if lo <= hi {
            out.push((lo, hi));
        }
        if a[i].1 < b[j].1 {
            i += 1;
        } else {
            j += 1;
        }
    }
    out
}

fn contains(set: &Set, c: u32) -> bool {
    set.iter().any(|&(a, b)| a <= c && c <= b)
}

fn class(name: char) -> Option<Set> {
    let set =
        |s: &[(char, char)]| normalize(s.iter().map(|&(a, b)| (a as u32, b as u32)).collect());
    let positive = match name.to_ascii_lowercase() {
        'd' => set(&[('0', '9')]),
        'w' => set(&[
            ('0', '9'),
            ('A', 'Z'),
            ('a', 'z'),
            ('_', '_'),
            ('\u{c0}', '\u{24f}'),
        ]),
        's' => set(&[('\t', '\r'), (' ', ' ')]),
        _ => return None,
    };
    Some(if name.is_ascii_uppercase() {
        negate(&positive)
    } else {
        positive
    })
}

fn is_word(c: Option<u32>) -> bool {
    c.is_some_and(|c| class('w').is_some_and(|w| contains(&w, c)))
}

struct Parser {
    chars: Vec<u32>,
    at: usize,
    flags: Flags,
    groups: HashMap<usize, Re>,
    names: HashMap<String, usize>,
    count: usize,
    depth: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).and_then(|&c| char::from_u32(c))
    }

    fn eat(&mut self, c: char) -> bool {
        let hit = self.peek() == Some(c);
        self.at += usize::from(hit);
        hit
    }

    fn eat_all(&mut self, text: &str) -> bool {
        let hit = text
            .chars()
            .enumerate()
            .all(|(i, c)| self.chars.get(self.at + i) == Some(&(c as u32)));
        if hit {
            self.at += text.len();
        }
        hit
    }

    fn until(&mut self, end: char) -> Option<String> {
        let mut out = String::new();
        loop {
            let c = self.peek()?;
            self.at += 1;
            if c == end {
                return Some(out);
            }
            out.push(c);
        }
    }

    fn alternatives(&mut self) -> Option<Re> {
        self.depth += 1;
        if self.depth > 60 {
            return None;
        }
        let mut all = vec![self.sequence()?];
        while self.eat('|') {
            all.push(self.sequence()?);
        }
        self.depth -= 1;
        Some(if all.len() == 1 {
            all.pop()?
        } else {
            Re::Alt(all)
        })
    }

    fn sequence(&mut self) -> Option<Re> {
        let mut parts = Vec::new();
        while let Some(c) = self.peek() {
            if c == '|' || c == ')' {
                break;
            }
            if self.flags.verbose {
                if c.is_ascii_whitespace() {
                    self.at += 1;
                    continue;
                }
                if c == '#' {
                    while self.peek().is_some_and(|c| c != '\n') {
                        self.at += 1;
                    }
                    continue;
                }
            }
            let atom = self.atom()?;
            parts.push(self.repeats(atom)?);
        }
        Some(Re::Cat(parts))
    }

    fn repeats(&mut self, mut atom: Re) -> Option<Re> {
        loop {
            let (min, max) = match self.peek() {
                Some('*') => (0, None),
                Some('+') => (1, None),
                Some('?') => (0, Some(1)),
                Some('{') => match self.bounds() {
                    Some(bounds) => bounds,
                    None => return Some(atom),
                },
                _ => return Some(atom),
            };
            self.at += 1;
            // `a*+` gives nothing back, which this model has no notion of.
            if self.peek() == Some('+') {
                return None;
            }
            self.eat('?');
            atom = Re::Repeat(Box::new(atom), min, max);
        }
    }

    /// `{2}`, `{2,}`, `{,3}`, `{2,3}`; leaves the position on the closing brace. Any other brace is
    /// a plain character.
    fn bounds(&mut self) -> Option<(u32, Option<u32>)> {
        let rest: String = self.chars[self.at + 1..]
            .iter()
            .take(24)
            .map_while(|&c| char::from_u32(c))
            .take_while(|&c| c != '}')
            .collect();
        if self.chars.get(self.at + 1 + rest.chars().count()) != Some(&('}' as u32)) {
            return None;
        }
        let number = |s: &str| {
            s.bytes()
                .all(|b| b.is_ascii_digit())
                .then(|| s.parse::<u32>().unwrap_or(u32::MAX))
        };
        let bounds = match rest.split_once(',') {
            _ if rest.is_empty() || rest == "," => return None,
            Some((a, b)) => {
                let min = if a.is_empty() { 0 } else { number(a)? };
                (min, if b.is_empty() { None } else { Some(number(b)?) })
            }
            None => (number(&rest)?, Some(number(&rest)?)),
        };
        self.at += 1 + rest.chars().count();
        Some(bounds)
    }

    fn one(&self, c: u32) -> Re {
        Re::Set(self.fold(vec![(c, c)]))
    }

    fn fold(&self, set: Set) -> Set {
        if !self.flags.ignore_case {
            return normalize(set);
        }
        let mut out = set.clone();
        for (a, b) in set {
            for c in a.max(65)..=b.min(122) {
                match c {
                    65..=90 => out.push((c + 32, c + 32)),
                    97..=122 => out.push((c - 32, c - 32)),
                    _ => {}
                }
            }
        }
        normalize(out)
    }

    fn atom(&mut self) -> Option<Re> {
        let raw = *self.chars.get(self.at)?;
        self.at += 1;
        Some(match char::from_u32(raw) {
            Some('.') if self.flags.dot_all => Re::Set(vec![(0, MAX_CHAR)]),
            Some('.') => Re::Set(negate(&vec![(10, 10)])),
            Some('^') if self.flags.multi_line => Re::Empty,
            Some('^') => Re::Start,
            Some('$') => Re::End,
            Some('[') => Re::Set(self.char_class()?),
            Some('(') => self.group()?,
            Some('\\') => self.escape()?,
            _ => self.one(raw),
        })
    }

    fn hex(&mut self, len: usize) -> Option<u32> {
        let mut value = 0;
        for _ in 0..len {
            value = value * 16 + self.peek()?.to_digit(16)?;
            self.at += 1;
        }
        Some(value)
    }

    /// The character an escape stands for, shared by classes and plain text.
    fn escaped_char(&mut self, c: char) -> Option<u32> {
        Some(match c {
            'n' => 10,
            't' => 9,
            'r' => 13,
            'f' => 12,
            'v' => 11,
            'a' => 7,
            'x' => self.hex(2)?,
            'u' => self.hex(4)?,
            'U' => self.hex(8)?,
            _ => c as u32,
        })
    }

    fn octal(&mut self, first: char, len: usize) -> Option<u32> {
        let mut value = first.to_digit(8)?;
        for _ in 1..len {
            let Some(d) = self.peek().and_then(|c| c.to_digit(8)) else {
                break;
            };
            value = value * 8 + d;
            self.at += 1;
        }
        Some(value)
    }

    fn escape(&mut self) -> Option<Re> {
        let raw = *self.chars.get(self.at)?;
        self.at += 1;
        let Some(c) = char::from_u32(raw) else {
            return Some(self.one(raw));
        };
        if let Some(set) = class(c) {
            return Some(Re::Set(set));
        }
        Some(match c {
            'b' => Re::WordEdge(true),
            'B' => Re::WordEdge(false),
            'A' => Re::Start,
            'Z' | 'z' => Re::End,
            '0' => {
                let c = self.octal(c, 3)?;
                self.one(c)
            }
            '1'..='9' => {
                let mut n = c.to_digit(10)? as usize;
                if let Some(d) = self.peek().and_then(|c| c.to_digit(10)) {
                    self.at += 1;
                    n = n * 10 + d as usize;
                }
                self.groups.get(&n)?.clone()
            }
            _ => {
                let c = self.escaped_char(c)?;
                self.one(c)
            }
        })
    }

    fn char_class(&mut self) -> Option<Set> {
        let negated = self.eat('^');
        let mut set: Set = Vec::new();
        let mut first = true;
        loop {
            let raw = *self.chars.get(self.at)?;
            self.at += 1;
            if raw == ']' as u32 && !first {
                break;
            }
            first = false;
            let from = match self.class_item(raw)? {
                Ok(c) => c,
                Err(named) => {
                    set.extend(named);
                    continue;
                }
            };
            let dash = self.peek() == Some('-')
                && self
                    .chars
                    .get(self.at + 1)
                    .is_some_and(|&c| c != ']' as u32);
            if !dash {
                set.push((from, from));
                continue;
            }
            self.at += 1;
            let raw = *self.chars.get(self.at)?;
            self.at += 1;
            match self.class_item(raw)? {
                Ok(to) if from <= to => set.push((from, to)),
                Ok(_) => return None,
                Err(named) => {
                    set.push((from, from));
                    set.push(('-' as u32, '-' as u32));
                    set.extend(named);
                }
            }
        }
        let set = self.fold(set);
        Some(if negated { negate(&set) } else { set })
    }

    fn class_item(&mut self, raw: u32) -> Option<Result<u32, Set>> {
        if raw != '\\' as u32 {
            return Some(Ok(raw));
        }
        let raw = *self.chars.get(self.at)?;
        self.at += 1;
        let Some(c) = char::from_u32(raw) else {
            return Some(Ok(raw));
        };
        if let Some(set) = class(c) {
            return Some(Err(set));
        }
        Some(Ok(match c {
            'b' => 8,
            '0'..='7' => self.octal(c, 3)?,
            _ => self.escaped_char(c)?,
        }))
    }

    fn group(&mut self) -> Option<Re> {
        let mut name = None;
        let mut captures = true;
        let outer = self.flags;
        if self.eat_all("?#") {
            self.until(')')?;
            return Some(Re::Empty);
        } else if self.eat_all("?P=") || self.eat_all("?P>") {
            let name = self.until(')')?;
            let n = *self.names.get(&name)?;
            return self.groups.get(&n).cloned();
        } else if self.eat_all("?=") || self.eat_all("?!") {
            let negated = self.chars[self.at - 1] == '!' as u32;
            let inner = self.alternatives()?;
            return self.eat(')').then(|| Re::Ahead(negated, Box::new(inner)));
        } else if self.eat_all("?<=") || self.eat_all("?<!") {
            self.alternatives()?;
            return self.eat(')').then_some(Re::Empty);
        } else if self.eat_all("?P<") || self.eat_all("?<") {
            name = Some(self.until('>')?);
        } else if self.eat_all("?:") {
            captures = false;
        } else if self.eat('?') {
            captures = false;
            let mut on = true;
            loop {
                let c = self.peek()?;
                self.at += 1;
                match c {
                    '-' => on = false,
                    'i' => self.flags.ignore_case = on,
                    's' => self.flags.dot_all = on,
                    'm' => self.flags.multi_line = on,
                    'x' => self.flags.verbose = on,
                    'a' | 'u' | 'L' => {}
                    ':' => break,
                    // Flags for the whole pattern stay on.
                    ')' => return Some(Re::Empty),
                    _ => return None,
                }
            }
        }
        if captures {
            self.count += 1;
        }
        let index = self.count;
        let inner = self.alternatives()?;
        if !self.eat(')') {
            return None;
        }
        self.flags = outer;
        if captures {
            self.groups.insert(index, inner.clone());
            if let Some(name) = name {
                self.names.insert(name, index);
            }
        }
        Some(inner)
    }
}

fn parse(pattern: &str, flags: Flags) -> Option<Re> {
    if pattern.len() > 6_000 {
        return None;
    }
    let mut parser = Parser {
        chars: pattern.chars().map(|c| c as u32).collect(),
        at: 0,
        flags,
        groups: HashMap::new(),
        names: HashMap::new(),
        count: 0,
        depth: 0,
    };
    let re = parser.alternatives()?;
    (parser.at == parser.chars.len()).then_some(re)
}

/// Can `re` match here when `next` is the next character (`None` at the end)?
fn can_start(re: &Re, next: Option<u32>) -> bool {
    match re {
        Re::Set(set) => next.is_some_and(|c| contains(set, c)),
        Re::Alt(all) => all.iter().any(|r| can_start(r, next)),
        Re::Repeat(inner, min, _) => *min == 0 || can_start(inner, next),
        Re::End => next.is_none(),
        Re::Cat(all) => {
            for part in all {
                if !can_be_empty(part, next) {
                    return can_start(part, next);
                }
                if can_start(part, next) && !matches!(part, Re::End) {
                    return true;
                }
            }
            true
        }
        _ => true,
    }
}

fn can_be_empty(re: &Re, next: Option<u32>) -> bool {
    match re {
        Re::Set(_) => false,
        Re::Cat(all) => all.iter().all(|r| can_be_empty(r, next)),
        Re::Alt(all) => all.iter().any(|r| can_be_empty(r, next)),
        Re::Repeat(inner, min, _) => *min == 0 || can_be_empty(inner, next),
        Re::End => next.is_none(),
        _ => true,
    }
}

fn is_one_char(re: &Re) -> bool {
    match re {
        Re::Set(_) => true,
        Re::Cat(all) => all.len() == 1 && is_one_char(&all[0]),
        Re::Alt(all) => all.iter().all(is_one_char),
        _ => false,
    }
}

enum Node {
    Jump(Vec<usize>),
    Char(Set, usize),
    /// A condition on the characters around, then the next node.
    Check(Re, usize),
    Accept,
}

struct Automaton {
    nodes: Vec<Node>,
    start: usize,
    /// Node numbers of the character states and, for each, the states that can follow with the
    /// number of ways to get there (counted up to 2).
    states: Vec<usize>,
    follow: Vec<Vec<(usize, u8)>>,
    /// Characters that together behave like every possible one.
    samples: Vec<u32>,
}

impl Automaton {
    fn new(re: &Re) -> Option<Self> {
        let mut a = Automaton {
            nodes: vec![Node::Accept],
            start: 0,
            states: Vec::new(),
            follow: Vec::new(),
            samples: Vec::new(),
        };
        a.start = a.build(re, 0)?;
        a.states = (0..a.nodes.len())
            .filter(|&i| matches!(a.nodes[i], Node::Char(..)))
            .collect();
        let index: HashMap<usize, usize> =
            a.states.iter().enumerate().map(|(i, &n)| (n, i)).collect();
        for &n in &a.states {
            let Node::Char(_, next) = &a.nodes[n] else {
                return None;
            };
            let mut ways = HashMap::new();
            let mut steps = 0;
            a.paths(*next, &mut HashSet::new(), &mut ways, &mut steps)?;
            let mut list: Vec<(usize, u8)> = ways.iter().map(|(n, &w)| (index[n], w)).collect();
            list.sort_unstable();
            a.follow.push(list);
        }
        let mut cuts: Vec<u32> = vec![
            0,
            'a' as u32,
            'A' as u32,
            '0' as u32,
            ' ' as u32,
            '\n' as u32,
            0x4e00,
        ];
        for &n in &a.states {
            if let Node::Char(set, _) = &a.nodes[n] {
                cuts.extend(set.iter().flat_map(|&(x, y)| [x, (y + 1).min(MAX_CHAR)]));
            }
        }
        cuts.sort_unstable();
        cuts.dedup();
        // Readable characters first: they make the shortest list of tries.
        cuts.sort_by_key(|&c| !(33..127).contains(&c));
        cuts.truncate(120);
        a.samples = cuts;
        Some(a)
    }

    fn add(&mut self, node: Node) -> Option<usize> {
        self.nodes.push(node);
        (self.nodes.len() <= MAX_STATES * 3).then_some(self.nodes.len() - 1)
    }

    fn build(&mut self, re: &Re, next: usize) -> Option<usize> {
        match re {
            Re::Empty => Some(next),
            Re::Set(set) => self.add(Node::Char(set.clone(), next)),
            Re::Cat(all) => all
                .iter()
                .rev()
                .try_fold(next, |next, r| self.build(r, next)),
            Re::Alt(all) => {
                let mut arms = Vec::new();
                for r in all {
                    arms.push(self.build(r, next)?);
                }
                self.add(Node::Jump(arms))
            }
            Re::Repeat(inner, min, max) => {
                let max = max.filter(|&m| m <= MAX_REPEAT_COPIES);
                let copies = (*min).min(MAX_REPEAT_COPIES);
                let mut at = next;
                let mut needed = copies;
                match max {
                    Some(max) => {
                        for _ in copies..max {
                            let body = self.build(inner, at)?;
                            at = self.add(Node::Jump(vec![body, next]))?;
                        }
                    }
                    None => {
                        let turn = self.add(Node::Jump(Vec::new()))?;
                        let body = self.build(inner, turn)?;
                        self.nodes[turn] = Node::Jump(vec![body, next]);
                        // `x+` goes round the same loop, so it is one body, not two.
                        at = if needed > 0 { body } else { turn };
                        needed = needed.saturating_sub(1);
                    }
                }
                for _ in 0..needed {
                    at = self.build(inner, at)?;
                }
                Some(at)
            }
            _ => self.add(Node::Check(re.clone(), next)),
        }
    }

    /// Counts the ways from `node` to each character state without reading anything. A way may
    /// use each edge once: an engine doesn't repeat a loop that matched nothing.
    fn paths(
        &self,
        node: usize,
        used: &mut HashSet<(usize, usize)>,
        ways: &mut HashMap<usize, u8>,
        steps: &mut usize,
    ) -> Option<()> {
        *steps += 1;
        if *steps > MAX_PATH_STEPS || used.len() > 300 {
            return None;
        }
        match &self.nodes[node] {
            Node::Char(..) => {
                let n = ways.entry(node).or_insert(0);
                *n = (*n + 1).min(2);
            }
            Node::Accept | Node::Check(Re::Start | Re::End, _) => {}
            Node::Check(_, next) => self.paths(*next, used, ways, steps)?,
            Node::Jump(to) => {
                for (i, &next) in to.iter().enumerate() {
                    if used.insert((node, i)) {
                        self.paths(next, used, ways, steps)?;
                        used.remove(&(node, i));
                    }
                }
            }
        }
        Some(())
    }

    fn set(&self, state: usize) -> &Set {
        match &self.nodes[self.states[state]] {
            Node::Char(set, _) => set,
            _ => unreachable!("only character states are listed"),
        }
    }

    /// Everything reachable from `from` before reading `next`.
    fn open(&self, from: &[usize], prev: Option<u32>, next: Option<u32>) -> (Vec<usize>, bool) {
        let mut seen = vec![false; self.nodes.len()];
        let mut stack = from.to_vec();
        let mut out = Vec::new();
        let mut accepts = false;
        while let Some(n) = stack.pop() {
            if std::mem::replace(&mut seen[n], true) {
                continue;
            }
            match &self.nodes[n] {
                Node::Accept => accepts = true,
                Node::Char(..) => out.push(n),
                Node::Jump(to) => stack.extend(to),
                Node::Check(check, to) => {
                    let holds = match check {
                        Re::Start => prev.is_none(),
                        Re::End => next.is_none(),
                        Re::WordEdge(yes) => (is_word(prev) != is_word(next)) == *yes,
                        // A longer condition isn't followed, so take it as possibly true.
                        Re::Ahead(true, re) => !(is_one_char(re) && can_start(re, next)),
                        Re::Ahead(false, re) => can_start(re, next),
                        _ => true,
                    };
                    if holds {
                        stack.push(*to);
                    }
                }
            }
        }
        (out, accepts)
    }

    /// Reads one character; `None` when a match is already complete before it.
    fn read(&self, from: &[usize], prev: Option<u32>, c: u32) -> Option<Vec<usize>> {
        let (open, accepts) = self.open(from, prev, Some(c));
        if accepts {
            return None;
        }
        let mut out: Vec<usize> = open
            .into_iter()
            .filter_map(|n| match &self.nodes[n] {
                Node::Char(set, next) if contains(set, c) => Some(*next),
                _ => None,
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        Some(out)
    }

    /// Does a search find a match anywhere in `text`?
    fn finds(&self, text: &str) -> bool {
        let mut at: Vec<usize> = vec![self.start];
        let mut prev = None;
        for c in text.chars().map(|c| c as u32) {
            match self.read(&at, prev, c) {
                None => return true,
                Some(next) => at = next,
            }
            at.push(self.start);
            prev = Some(c);
        }
        self.open(&at, prev, None).1
    }

    /// True when `prefix`, many times `pump` and some ending never match. With `anywhere` the
    /// match may start at any character.
    fn fails(&self, prefix: &[u32], pump: &[u32], anywhere: bool) -> bool {
        let mut at = vec![self.start];
        let mut prev = None;
        let step = |at: &mut Vec<usize>, prev: &mut Option<u32>, c: u32| -> bool {
            let Some(mut next) = self.read(at, *prev, c) else {
                return false;
            };
            if anywhere {
                next.push(self.start);
            }
            *at = next;
            *prev = Some(c);
            true
        };
        for &c in prefix {
            if !step(&mut at, &mut prev, c) {
                return false;
            }
        }
        for _ in 0..(self.states.len() + 2).min(80) {
            let before = at.clone();
            for &c in pump {
                if !step(&mut at, &mut prev, c) {
                    return false;
                }
            }
            if at == before {
                break;
            }
        }
        // Look for an ending that leaves no match.
        let mut queue = VecDeque::from([(at, prev, 0)]);
        let mut seen = HashSet::new();
        while let Some((at, prev, depth)) = queue.pop_front() {
            if !self.open(&at, prev, None).1 {
                return true;
            }
            if depth >= 3 || seen.len() > 300 {
                continue;
            }
            for &c in &self.samples {
                let (mut at, mut prev) = (at.clone(), prev);
                if step(&mut at, &mut prev, c) && seen.insert((at.clone(), is_word(prev))) {
                    queue.push_back((at, prev, depth + 1));
                }
            }
        }
        false
    }

    /// Characters of `set`, spread over the kinds the pattern tells apart.
    fn pick(&self, set: &Set, variant: usize) -> Option<u32> {
        let all: Vec<u32> = self
            .samples
            .iter()
            .copied()
            .filter(|&c| contains(set, c))
            .take(MAX_VARIANTS)
            .collect();
        if all.is_empty() {
            return set.first().map(|r| r.0);
        }
        Some(all[variant % all.len()])
    }

    /// Shortest way from the start to `state`, as the character sets read, `state` included.
    fn prefix_to(&self, state: usize) -> Option<Vec<usize>> {
        let index: HashMap<usize, usize> = self
            .states
            .iter()
            .enumerate()
            .map(|(i, &n)| (n, i))
            .collect();
        let mut first = HashMap::new();
        let mut steps = 0;
        // At the start of the text `^` holds.
        let mut stack = vec![self.start];
        let mut seen = HashSet::new();
        while let Some(n) = stack.pop() {
            steps += 1;
            if steps > MAX_PATH_STEPS || !seen.insert(n) {
                continue;
            }
            match &self.nodes[n] {
                Node::Char(..) => {
                    first.insert(index[&n], ());
                }
                Node::Jump(to) => stack.extend(to),
                Node::Check(Re::End, _) | Node::Accept => {}
                Node::Check(_, to) => stack.push(*to),
            }
        }
        let mut from: HashMap<usize, Option<usize>> = HashMap::new();
        let mut queue = VecDeque::new();
        let mut starts: Vec<usize> = first.into_keys().collect();
        starts.sort_unstable();
        for s in starts {
            from.insert(s, None);
            queue.push_back(s);
        }
        while let Some(s) = queue.pop_front() {
            if s == state {
                let mut path = vec![s];
                let mut at = s;
                while let Some(Some(p)) = from.get(&at) {
                    path.push(*p);
                    at = *p;
                }
                path.reverse();
                return Some(path);
            }
            for &(t, _) in &self.follow[s] {
                if !self.set(t).is_empty() && !from.contains_key(&t) {
                    from.insert(t, Some(s));
                    queue.push_back(t);
                }
            }
        }
        None
    }

    /// Loops that read the same text in two ways: a state and the character sets of one round.
    fn doubled_loops(&self) -> Option<Vec<(usize, Vec<Set>)>> {
        let n = self.states.len();
        let follow: Vec<Vec<usize>> = self
            .follow
            .iter()
            .map(|f| f.iter().map(|x| x.0).collect())
            .collect();
        let part = components(&follow);
        let mut out = Vec::new();
        for s in 0..n {
            for &(t, ways) in &self.follow[s] {
                if ways > 1
                    && part[s] == part[t]
                    && !self.set(t).is_empty()
                    && out.len() < MAX_CANDIDATES
                {
                    // From `s` over `t` back to `s`.
                    let mut path = vec![t];
                    if s != t {
                        path.extend(shortest(&follow, t, s)?);
                    }
                    out.push((s, path.iter().map(|&x| self.set(x).clone()).collect()));
                }
            }
        }
        // Pairs of states that can be reached together from one state and get back to one.
        let mut ids: HashMap<(usize, usize), usize> = HashMap::new();
        let mut pairs = Vec::new();
        let mut edges: Vec<Vec<usize>> = Vec::new();
        for s in 0..n {
            if follow[s].iter().any(|&t| part[t] == part[s]) {
                ids.insert((s, s), pairs.len());
                pairs.push((s, s));
            }
        }
        let mut at = 0;
        let mut work = 0;
        while at < pairs.len() {
            let (a, b) = pairs[at];
            let mut to = Vec::new();
            for &x in &follow[a] {
                for &y in &follow[b] {
                    work += 1;
                    if part[x] != part[a] || part[y] != part[b] {
                        continue;
                    }
                    let key = (x.min(y), x.max(y));
                    if x != y && intersect(self.set(x), self.set(y)).is_empty() {
                        continue;
                    }
                    let id = *ids.entry(key).or_insert_with(|| {
                        pairs.push(key);
                        pairs.len() - 1
                    });
                    to.push(id);
                }
            }
            if work > MAX_PRODUCT_EDGES {
                return None;
            }
            to.sort_unstable();
            to.dedup();
            edges.push(to);
            at += 1;
        }
        let group = components(&edges);
        let mut split: HashMap<usize, Vec<usize>> = HashMap::new();
        for (i, &(a, b)) in pairs.iter().enumerate() {
            if a != b {
                split.entry(group[i]).or_default().push(i);
            }
        }
        for (i, &(a, b)) in pairs.iter().enumerate() {
            if a != b || out.len() >= MAX_CANDIDATES {
                continue;
            }
            let Some(&other) = split.get(&group[i]).and_then(|v| v.first()) else {
                continue;
            };
            let (Some(there), Some(back)) =
                (shortest(&edges, i, other), shortest(&edges, other, i))
            else {
                continue;
            };
            let round = there
                .iter()
                .chain(&back)
                .map(|&p| intersect(self.set(pairs[p].0), self.set(pairs[p].1)))
                .collect();
            out.push((a, round));
        }
        Some(out)
    }
}

/// Number of the strongly connected component of each node (Kosaraju, without recursion).
fn components(edges: &[Vec<usize>]) -> Vec<usize> {
    let n = edges.len();
    let mut order = Vec::with_capacity(n);
    let mut seen = vec![false; n];
    for root in 0..n {
        if std::mem::replace(&mut seen[root], true) {
            continue;
        }
        let mut stack = vec![(root, 0)];
        while let Some((node, i)) = stack.pop() {
            if let Some(&next) = edges[node].get(i) {
                stack.push((node, i + 1));
                if !std::mem::replace(&mut seen[next], true) {
                    stack.push((next, 0));
                }
            } else {
                order.push(node);
            }
        }
    }
    let mut back = vec![Vec::new(); n];
    for (from, list) in edges.iter().enumerate() {
        for &to in list {
            back[to].push(from);
        }
    }
    let mut part = vec![usize::MAX; n];
    for &root in order.iter().rev() {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            if part[node] == usize::MAX {
                part[node] = root;
                stack.extend(&back[node]);
            }
        }
    }
    part
}

/// The nodes after `from` on a shortest way to `to`; at least one step when they are the same.
fn shortest(edges: &[Vec<usize>], from: usize, to: usize) -> Option<Vec<usize>> {
    let mut parent: HashMap<usize, usize> = HashMap::new();
    let mut queue = VecDeque::from([from]);
    while let Some(node) = queue.pop_front() {
        for &next in &edges[node] {
            if parent.contains_key(&next) {
                continue;
            }
            parent.insert(next, node);
            if next == to {
                let mut path = vec![to];
                let mut at = node;
                while at != from {
                    path.push(at);
                    at = parent[&at];
                }
                path.reverse();
                return Some(path);
            }
            queue.push_back(next);
        }
    }
    None
}

fn compile(pattern: &str, flags: Flags) -> Option<Automaton> {
    let a = Automaton::new(&parse(pattern, flags)?)?;
    (a.states.len() <= MAX_STATES).then_some(a)
}

/// True when some input makes a backtracking engine try exponentially many ways.
pub(crate) fn is_exponential(pattern: &str, flags: Flags) -> bool {
    // Without a repeat inside a repeat (or an alternative in one) there is nothing to double.
    if !pattern.contains(['*', '+', '{']) {
        return false;
    }
    let Some(a) = compile(pattern, flags) else {
        return false;
    };
    let Some(loops) = a.doubled_loops() else {
        return false;
    };
    loops.iter().any(|(state, round)| {
        let Some(prefix) = a.prefix_to(*state) else {
            return false;
        };
        (0..MAX_VARIANTS).any(|v| {
            let pump: Option<Vec<u32>> = round.iter().map(|s| a.pick(s, v)).collect();
            let head =
                |v| -> Option<Vec<u32>> { prefix.iter().map(|&s| a.pick(a.set(s), v)).collect() };
            let (Some(pump), Some(same), Some(plain)) = (pump, head(v), head(0)) else {
                return false;
            };
            a.fails(&same, &pump, false) || (same != plain && a.fails(&plain, &pump, false))
        })
    })
}

/// True when the time grows with the square of the input: two loops next to each other read the
/// same character, or a loop starts anew at every character of a search. `anchored` is for calls
/// that only match at the start of the text.
pub(crate) fn is_quadratic(pattern: &str, flags: Flags, anchored: bool) -> bool {
    if !pattern.contains(['*', '+', '{']) {
        return false;
    }
    let Some(a) = compile(pattern, flags) else {
        return false;
    };
    let loops: Vec<usize> = (0..a.states.len())
        .filter(|&s| a.follow[s].iter().any(|&(t, _)| t == s))
        .collect();
    a.samples.iter().take(40).any(|&c| {
        let reads = |s: usize| contains(a.set(s), c);
        let pumped: Vec<usize> = loops.iter().copied().filter(|&s| reads(s)).collect();
        if pumped.is_empty() {
            return false;
        }
        // States reached from `from` by reading only `c`.
        let reach = |from: Vec<usize>| {
            let mut seen: HashSet<usize> = HashSet::new();
            let mut stack = from;
            while let Some(s) = stack.pop() {
                for &(t, _) in &a.follow[s] {
                    if reads(t) && seen.insert(t) {
                        stack.push(t);
                    }
                }
            }
            seen
        };
        let two_loops = pumped.iter().any(|&p| {
            let next = reach(vec![p]);
            pumped.iter().any(|&q| q != p && next.contains(&q))
                && a.prefix_to(p).is_some_and(|path| {
                    let head: Option<Vec<u32>> =
                        path.iter().map(|&s| a.pick(a.set(s), 0)).collect();
                    head.is_some_and(|h| a.fails(&h, &[c], !anchored))
                })
        });
        if two_loops || anchored {
            return two_loops;
        }
        // Not at the start of the text, so `^` doesn't hold.
        let (open, _) = a.open(&[a.start], Some(c), Some(c));
        let first: Vec<usize> = (0..a.states.len())
            .filter(|&s| open.contains(&a.states[s]) && reads(s))
            .collect();
        let mut near = reach(first.clone());
        near.extend(first);
        // Another character first, because a match at the very start ends the search.
        pumped.iter().any(|q| near.contains(q))
            && (a.fails(&[c], &[c], true)
                || a.samples
                    .iter()
                    .take(20)
                    .any(|&x| a.fails(&[x, c], &[c], true)))
    })
}

/// True when the pattern looks for script tags or comments but misses a spelling browsers accept.
pub(crate) fn misses_html_tags(pattern: &str, flags: Flags) -> bool {
    if !pattern.contains('<') {
        return false;
    }
    let Some(a) = compile(pattern, flags) else {
        return false;
    };
    // A pattern that also takes plain text isn't a tag filter.
    if a.finds("foo") || a.finds("") {
        return false;
    }
    const SCRIPTS: &[&str] = &[
        "<script>foo</script>",
        "<script>\nfoo\n</script>",
        "<SCRIPT>foo</SCRIPT>",
        "<sCrIpT>foo</ScRiPt>",
        "<script src='foo'></script>",
        "<script src=\"foo\"></script>",
        "<script\tsrc='foo'></script>",
        "<script>foo</script >",
        "<script>foo</script\t\n bar>",
    ];
    let whole = |text: &str| !a.finds(&text[..text.len() - 1]) && a.finds(text);
    if whole(SCRIPTS[0]) {
        // One that wants more of the tag than its name looks for certain scripts only.
        return SCRIPTS.iter().any(|s| !a.finds(s));
    }
    whole("<!-- foo --!>") && !a.finds("<!--\nfoo\n--!>")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slow(p: &str) -> bool {
        is_exponential(p, Flags::default())
    }

    #[test]
    fn nested_and_overlapping_repeats_that_can_fail_are_exponential() {
        for p in [
            r"^([a-z]+)+$",
            r"(a*)*b",
            r"(a*)+b",
            r"(a|aa?)*b",
            r"((\d|[0-9])*)x",
            r"^(\w+\s?)*$",
            r"(\d+(X\d+)?)+$",
            r"([^X]+)*$",
            r"/(\\/|.)*?/[gim]*(?=\W|$)",
            r"a{2,3}(b+)+X",
            r"(?:.*,)*[ \t]*([^ \t]+)[ \t]+realm=(['\x22]?)(\w*)\2",
            r"([\n\s]+)*(.)",
            r"X(\u0061|a)*Y",
            r"\b(\d|0)*x",
        ] {
            assert!(slow(p), "{p}");
        }
    }

    #[test]
    fn repeats_with_one_way_to_match_or_no_way_to_fail_are_fine() {
        for p in [
            r"^[a-z]+$",
            r"(a?)*b",
            r"(.|\n)*!",
            r"(\r\n|\r|\n)+",
            r"(\d+(X\d+)?)+",
            r"^([^>]+)*(>|$)",
            r"(a+)*[\s\S]",
            r"((ab)+)*ababab",
            r"^((;|^)a+)+$",
            r"(\w+\s)*x",
            r"^\w+@[a-z]+\.com$",
            r"\s*(\d+)\s*(\S+) (.*)",
            r"a{|b}",
            r"(?>a+)+b",
        ] {
            assert!(!slow(p), "{p}");
        }
    }

    #[test]
    fn flags_change_what_a_dot_matches() {
        let dot_all = Flags {
            dot_all: true,
            ..Flags::default()
        };
        assert!(is_exponential(r"(?:.|\n)*b", dot_all));
        assert!(slow(r"(?s)(?:.|\n)*b"));
        assert!(!slow(r"(?i)(?:.|\n)*b"));
    }

    #[test]
    fn quadratic_patterns() {
        let quadratic = |p, anchored| is_quadratic(p, Flags::default(), anchored);
        assert!(quadratic(r"^\s+|\s+$", false));
        assert!(quadratic(r"^0\.\d+E?\d+$", true));
        assert!(!quadratic(r"\s+$", true));
        assert!(!quadratic(r"^\s+", false));
        assert!(!quadratic(r"^\w+$", false));
        assert!(!quadratic(r"[^a-z]", false));
        assert!(!quadratic(r"\s+", false));
    }

    #[test]
    fn script_filters_must_take_every_spelling() {
        let i = Flags {
            ignore_case: true,
            ..Flags::default()
        };
        let is = Flags { dot_all: true, ..i };
        assert!(misses_html_tags(r"<script.*?>.*?</script>", is));
        assert!(misses_html_tags(r"<script[^>]*?>.*?</script[^>]*>", i));
        assert!(misses_html_tags(r"<!--.*--!?>", i));
        assert!(!misses_html_tags(r"<script.*?>.*?</script[^>]*>", is));
        assert!(!misses_html_tags(
            r"<script[^>]*?>[\s\S]*?</script[^>]*?>",
            i
        ));
        assert!(!misses_html_tags(r"<!--.*--!?>", is));
        assert!(!misses_html_tags(r"<!--.*-->", i));
        assert!(!misses_html_tags(r"<b>(.*)</b>", i));
        assert!(!misses_html_tags(r"<[^>]+>", i));
        assert!(!misses_html_tags(r"<script", i));
    }

    #[test]
    fn odd_patterns_end_quickly() {
        let long = "(a|b|c|d|e|f|g)*".repeat(40);
        let deep = "(".repeat(200) + "a" + &")*".repeat(200);
        for p in [
            long.as_str(),
            deep.as_str(),
            "(",
            "[",
            "a{99999}{99999}",
            "(?(1)a|b)",
            "\\",
        ] {
            slow(p);
            is_quadratic(p, Flags::default(), false);
        }
    }
}
