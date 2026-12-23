//! Exact test for exponential backtracking (CWE-1333).
//!
//! A backtracking engine only blows up when a loop can read the same text in two ways, as in
//! `(\w+\s*)+`. `(?:public\s+|static\s+)*` nests quantifiers too, but each text has one reading.
//! The pattern becomes a position automaton, and a loop is ambiguous when two different walks
//! over the same text start and end at the same position.

use std::collections::{HashMap, HashSet};

/// Patterns above this many positions are left to the caller's simpler rule.
const MAX_POSITIONS: usize = 600;
const MAX_PAIR_EDGES: usize = 1_500_000;

/// Characters a position can read: one bit per ASCII character, one for the end of the text, and
/// one for each kind of the other characters.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Chars(u128, u16);

const OTHER_LETTER: u16 = 1;
const END: u16 = 2;
const OTHER_SPACE: u16 = 4;
const OTHER_DIGIT: u16 = 8;
const OTHER_MARK: u16 = 16;
const OTHER_SIGN: u16 = 32;
/// U+E000 to U+F8FF. Address patterns list them apart from the letters.
const PRIVATE_USE: u16 = 64;
/// The parts of an emoji: a picture, its skin tone, how it is drawn, and what joins two of them.
const PICTURE: u16 = 128;
const SKIN_TONE: u16 = 256;
const VARIATION: u16 = 512;
const JOINER: u16 = 1024;
const EMOJI: u16 = PICTURE | SKIN_TONE | VARIATION | JOINER;
const COMMON: u16 = OTHER_LETTER | OTHER_SPACE | OTHER_DIGIT | OTHER_MARK | OTHER_SIGN | EMOJI;
const NOT_ASCII: u16 = COMMON | PRIVATE_USE;
const FIRST_PRIVATE: char = '\u{e000}';
const LAST_PRIVATE: char = '\u{f8ff}';

impl Chars {
    const NONE: Chars = Chars(0, 0);
    const END: Chars = Chars(0, END);

    fn one(c: char) -> Self {
        match c {
            '\u{200d}' => return Chars(0, JOINER),
            '\u{fe00}'..='\u{fe0f}' => return Chars(0, VARIATION),
            '\u{1f3fb}'..='\u{1f3ff}' => return Chars(0, SKIN_TONE),
            '\u{1f000}'..='\u{1faff}' => return Chars(0, PICTURE | OTHER_SIGN),
            _ => {}
        }
        if c.is_ascii() {
            Chars(1 << (c as u32), 0)
        } else if (FIRST_PRIVATE..=LAST_PRIVATE).contains(&c) {
            Chars(0, PRIVATE_USE)
        } else if c.is_whitespace() {
            Chars(0, OTHER_SPACE)
        } else if c.is_alphabetic() {
            Chars(0, OTHER_LETTER)
        } else if c.is_numeric() {
            Chars(0, OTHER_DIGIT)
        } else {
            Chars(0, OTHER_SIGN | OTHER_MARK)
        }
    }

    fn any_of(text: &str) -> Self {
        text.chars()
            .fold(Chars::NONE, |set, c| set.or(Chars::one(c)))
    }

    /// `\p{name}`, with the names that are common in patterns.
    fn property(name: &str) -> Option<Self> {
        let letter = Chars::range('a', 'z')
            .or(Chars::range('A', 'Z'))
            .or(Chars(0, OTHER_LETTER));
        Some(match name.rsplit('=').next()? {
            "L" | "Lu" | "Ll" | "Letter" | "Alphabetic" | "Latin" => letter,
            "N" | "Nd" | "Number" | "Decimal_Number" => {
                Chars::range('0', '9').or(Chars(0, OTHER_DIGIT))
            }
            "M" | "Mn" | "Mark" | "Nonspacing_Mark" => Chars(0, OTHER_MARK | VARIATION),
            "P" | "Punctuation" => {
                Chars::any_of("!\"#%&'()*,-./:;?@[\\]_{}").or(Chars(0, OTHER_SIGN))
            }
            "S" | "Symbol" => {
                Chars::any_of("$+<=>^`|~").or(Chars(0, OTHER_SIGN | PICTURE | SKIN_TONE))
            }
            "Extended_Pictographic" | "ExtPict" => Chars(0, OTHER_SIGN | PICTURE),
            "Emoji_Modifier" | "EMod" => Chars(0, SKIN_TONE),
            "Sc" | "Currency_Symbol" => Chars::one('$').or(Chars(0, OTHER_SIGN)),
            "Sm" | "Math_Symbol" => Chars::any_of("+<=>|~").or(Chars(0, OTHER_SIGN)),
            "Z" | "Zs" | "Space_Separator" | "White_Space" => Chars::class('s')?,
            _ => return None,
        })
    }

    fn range(a: char, b: char) -> Self {
        let mut set = Chars::NONE;
        for c in (a as u32)..=(b as u32).min(127) {
            set.0 |= 1 << c;
        }
        if b as u32 > 127 && (a < FIRST_PRIVATE || b > LAST_PRIVATE) {
            set.1 |= COMMON;
        }
        if a <= LAST_PRIVATE && b >= FIRST_PRIVATE {
            set.1 |= PRIVATE_USE;
        }
        set
    }

    /// The character of a set with one member. All non-ASCII ones count as the same.
    fn only(self) -> Option<char> {
        match self {
            Chars(bits, 0) if bits.count_ones() == 1 => char::from_u32(bits.trailing_zeros()),
            Chars(0, rest) if rest & NOT_ASCII != 0 => Some('\u{80}'),
            _ => None,
        }
    }

    fn or(self, o: Self) -> Self {
        Chars(self.0 | o.0, self.1 | o.1)
    }

    fn not(self) -> Self {
        Chars(!self.0, !self.1 & NOT_ASCII)
    }

    fn meets(self, o: Self) -> bool {
        self.0 & o.0 != 0 || self.1 & o.1 != 0
    }

    /// `\d`, `\w`, `\s` and their opposites.
    fn class(c: char) -> Option<Self> {
        let digit = Chars::range('0', '9');
        let word = digit
            .or(Chars::range('a', 'z'))
            .or(Chars::range('A', 'Z'))
            .or(Chars::one('_'));
        let space = Chars::range('\t', '\r')
            .or(Chars::one(' '))
            .or(Chars(0, OTHER_SPACE));
        Some(match c {
            'd' => digit,
            'D' => digit.not(),
            'w' => word,
            'W' => word.not(),
            's' => space,
            'S' => space.not(),
            _ => return None,
        })
    }
}

/// Part of the automaton: where it can start and end, and whether it can be empty.
#[derive(Clone, Default)]
struct Part {
    first: Vec<usize>,
    last: Vec<usize>,
    empty: bool,
    /// Holds a condition such as `\b` or `(?!…)`, which can fail after the text before it.
    tests: bool,
}

struct Builder<'p> {
    text: &'p [char],
    at: usize,
    chars: Vec<Chars>,
    /// ASCII characters that a `(?!ab)` rules out behind each position, as one bit each.
    banned: Vec<u128>,
    /// The one or two characters of the `(?!…)` that was just read.
    ban: Option<(u128, Option<u128>)>,
    /// Positions with a condition behind them, so the match can still fail there.
    tested: HashSet<usize>,
    next: HashSet<(usize, usize)>,
    /// Steps that can be taken in two ways, as the inner and the outer loop of `(a+)+`.
    doubled: Vec<(usize, usize)>,
    /// Where each numbered group starts in `text`, and whether it was read to its end.
    groups: Vec<(usize, bool)>,
    /// `x(?!ab)`: the position of `x`, with `a` and `b`.
    guards: Vec<(usize, u128, u128)>,
    /// The non-ASCII character that was read last.
    code: char,
}

impl Builder<'_> {
    fn peek(&self) -> Option<char> {
        self.text.get(self.at).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        let hit = self.peek() == Some(c);
        self.at += usize::from(hit);
        hit
    }

    fn leaf(&mut self, set: Chars) -> Option<Part> {
        if self.chars.len() >= MAX_POSITIONS {
            return None;
        }
        self.chars.push(set);
        self.banned.push(0);
        let p = self.chars.len() - 1;
        Some(Part {
            first: vec![p],
            last: vec![p],
            ..Part::default()
        })
    }

    fn join(&mut self, a: Part, b: Part) -> Part {
        for &l in &a.last {
            for &f in &b.first {
                self.next.insert((l, f));
            }
        }
        let mut first = a.first;
        if a.empty {
            first.extend(&b.first);
        }
        let mut last = b.last;
        if b.empty {
            last.extend(&a.last);
        }
        Part {
            first,
            last,
            empty: a.empty && b.empty,
            tests: a.tests || b.tests,
        }
    }

    fn repeat(&mut self, a: &Part) {
        for &l in &a.last {
            for &f in &a.first {
                if !self.next.insert((l, f)) {
                    self.doubled.push((l, f));
                }
            }
        }
    }

    fn either(&mut self) -> Option<Part> {
        let mut all = self.sequence()?;
        while self.eat('|') {
            let b = self.sequence()?;
            all.first.extend(b.first);
            all.last.extend(b.last);
            all.empty |= b.empty;
            all.tests |= b.tests;
        }
        Some(all)
    }

    fn sequence(&mut self) -> Option<Part> {
        let mut all = Part {
            empty: true,
            ..Part::default()
        };
        // The character just read, when it was a single one.
        let mut single = None;
        while self.peek().is_some_and(|c| c != '|' && c != ')') {
            let from = self.at;
            let ban = self.ban.take();
            let again =
                self.text[from] == '\\' && matches!(self.text.get(from + 1), Some('1'..='9'));
            let mut part = self.atom()?;
            if let (Some(p), Some((a, b))) = (single, self.ban) {
                match b {
                    Some(b) => self.guards.push((p, a, b)),
                    None => self.banned[p] |= a,
                }
            }
            let to = self.at;
            let read = part.first.first().copied();
            single = read.filter(|p| {
                part.first == part.last && part.first.len() == 1 && !self.next.contains(&(*p, *p))
            });
            single = single.filter(|_| !part.empty && !part.tests);
            if let Some((min, max)) = self.quantifier()? {
                single = None;
                let after = self.at;
                // `x{2,4}` is written out as `xx(x(x)?)?`: a copy follows only the one before
                // it. A high limit is as good as none.
                let max = max.filter(|n| *n <= 12);
                let min = if part.empty { 0 } else { min.min(12) };
                let copies = max.unwrap_or(min).max(1);
                let mut copy = part.clone();
                for n in 2..=copies {
                    self.at = from;
                    let more = self.atom()?;
                    debug_assert_eq!(self.at, to);
                    for &l in &copy.last {
                        self.next.extend(more.first.iter().map(|&f| (l, f)));
                    }
                    if n <= min {
                        part.last.clear();
                    }
                    part.last.extend(&more.last);
                    copy = more;
                }
                // A text that is read once more has a loop of its own.
                let own = copy.first.first().copied();
                let loops = again && own.is_some_and(|p| self.next.contains(&(p, p)));
                if max.is_none() && !loops {
                    self.repeat(&copy);
                }
                part.empty = min == 0;
                self.at = after;
            } else if let Some(ban) = ban {
                self.forbid(&mut part, ban)?;
            }
            if part.tests {
                self.tested.extend(&all.last);
            }
            all = self.join(all, part);
        }
        self.ban = None;
        Some(all)
    }

    /// The `x` in `(?!a)x` is no `a`. In `(?!ab)x` it is no `a`, or no `b` follows it.
    fn forbid(&mut self, part: &mut Part, (a, b): (u128, Option<u128>)) -> Option<()> {
        let &[p] = part.first.as_slice() else {
            return Some(());
        };
        let single = part.last == [p] && !part.empty && !self.next.contains(&(p, p));
        let both = self.chars[p].0 & a;
        if !single || both == 0 {
            return Some(());
        }
        self.chars[p].0 &= !a;
        if let Some(b) = b {
            let start = self.leaf(Chars(both, 0))?;
            self.banned[start.first[0]] = b;
            part.first.extend(&start.first);
            part.last.extend(&start.last);
        }
        Some(())
    }

    /// The part after `(?!`. Leaving out a condition only adds readings, so only the simple ones
    /// of one or two characters are kept for the character that follows.
    fn not_ahead(&mut self) -> Option<Part> {
        let (from, p) = (self.at, self.chars.len());
        let part = self.either()?;
        // `\1` and `\p{Lu}` stand for less than the characters kept for them.
        let wide = self.text[from..self.at]
            .windows(2)
            .any(|pair| pair[0] == '\\' && matches!(pair[1], '0'..='9' | 'p' | 'P'));
        let plain = !part.tests && !part.empty && !wide && part.first == [p];
        let steps = |l: usize, f: usize| self.next.contains(&(l, f));
        self.ban = match self.chars[p..] {
            [a] if plain && !steps(p, p) => Some((a.0, None)),
            [a, b]
                if plain
                    && part.last == [p + 1]
                    && !steps(p, p)
                    && !steps(p + 1, p + 1)
                    && !steps(p + 1, p) =>
            {
                Some((a.0, Some(b.0)))
            }
            _ => None,
        };
        self.eat(')').then(Self::condition)
    }

    fn condition() -> Part {
        Part {
            empty: true,
            tests: true,
            ..Part::default()
        }
    }

    /// `x(?!ab)`: each `a` that may follow `x` gets a place of its own, behind which no `b` can
    /// stand. `None` when that makes the automaton too large.
    fn split_guarded(&mut self, after: &mut Vec<Vec<usize>>) -> Option<()> {
        while let Some((p, first, then)) = self.guards.pop() {
            let steps = std::mem::take(&mut after[p]);
            let mut kept = Vec::with_capacity(steps.len() + 1);
            let mut own = Vec::new();
            for step in steps {
                let set = self.chars[step];
                let both = set.0 & first;
                if both == 0 {
                    kept.push(step);
                    continue;
                }
                let ban = self.banned[step];
                let rest = (Chars(set.0 & !first, set.1), ban);
                for (chars, ban) in [rest, (Chars(both, 0), ban | then)] {
                    if chars == Chars::NONE {
                        continue;
                    }
                    let copy = after.len();
                    if copy >= MAX_POSITIONS {
                        return None;
                    }
                    self.chars.push(chars);
                    self.banned.push(ban);
                    after.push(after[step].clone());
                    kept.push(copy);
                    if step == p {
                        own.push(copy);
                    }
                    let same = self.guards.iter().filter(|guard| guard.0 == step);
                    let same: Vec<_> = same.map(|guard| (copy, guard.1, guard.2)).collect();
                    self.guards.extend(same);
                }
            }
            for copy in own {
                after[copy] = kept.clone();
            }
            after[p] = kept;
        }
        Some(())
    }

    /// `(min, max)`, with no max for an open end. The outer `None` means "not understood".
    #[allow(clippy::type_complexity)]
    fn quantifier(&mut self) -> Option<Option<(usize, Option<usize>)>> {
        let found = match self.peek() {
            Some('*') => (0, None),
            Some('+') => (1, None),
            Some('?') => (0, Some(1)),
            Some('{') => {
                let rest: String = self.text[self.at + 1..]
                    .iter()
                    .take_while(|c| **c != '}')
                    .collect();
                let (low, high) = match rest.split_once(',') {
                    Some((low, high)) => (low, Some(high)),
                    None => (rest.as_str(), None),
                };
                let Ok(low) = low.parse::<usize>() else {
                    return Some(None); // a plain `{`
                };
                let high = match high {
                    None => Some(low),
                    Some("") => None,
                    Some(n) => Some(n.parse().ok()?),
                };
                self.at += rest.chars().count() + 1;
                (low, high)
            }
            _ => return Some(None),
        };
        self.at += 1;
        self.eat('?');
        Some(Some(found))
    }

    fn atom(&mut self) -> Option<Part> {
        let c = self.peek()?;
        let open = self.at;
        self.at += 1;
        let nothing = Part {
            empty: true,
            ..Part::default()
        };
        match c {
            '(' => {
                let mut numbered = true;
                if self.eat('?') {
                    if self.eat('<') {
                        if self.eat('=') || self.eat('!') {
                            self.either()?;
                            return self.eat(')').then(Self::condition);
                        }
                        while self.peek()? != '>' {
                            self.at += 1;
                        }
                        self.at += 1;
                    } else if self.eat('!') {
                        return self.not_ahead();
                    } else if self.eat('=') {
                        // Read for its own loops.
                        self.either()?;
                        return self.eat(')').then(Self::condition);
                    } else if self.eat(':') {
                        numbered = false;
                    } else {
                        return None;
                    }
                }
                if numbered {
                    self.set_group(open, false);
                }
                let part = self.either()?;
                if numbered {
                    self.set_group(open, true);
                }
                self.eat(')').then_some(part)
            }
            '[' => {
                let set = self.set()?;
                self.leaf(set)
            }
            '.' => self.leaf(Chars::one('\n').or(Chars::one('\r')).not()),
            '^' => Some(nothing),
            '$' => self.leaf(Chars::END),
            '\\' => {
                if matches!(self.peek()?, 'b' | 'B') {
                    self.at += 1;
                    return Some(Self::condition());
                }
                if matches!(self.peek()?, '1'..='9') {
                    return self.group_again();
                }
                let set = self.escape()?;
                self.leaf(set)
            }
            c => self.leaf(Chars::one(c)),
        }
    }

    /// Notes that the numbered group at `open` begins, or that it was read to its end.
    fn set_group(&mut self, open: usize, closed: bool) {
        match self.groups.iter_mut().find(|group| group.0 == open) {
            Some(group) => group.1 = closed,
            None => self.groups.push((open, closed)),
        }
    }

    /// `\1`: it reads characters that the group can read, so the group is read once more.
    fn group_again(&mut self) -> Option<Part> {
        let mut number = 0usize;
        while let Some(digit) = self.peek().and_then(|c| c.to_digit(10)) {
            number = (number * 10 + digit as usize).min(1000);
            self.at += 1;
        }
        let &(open, closed) = self.groups.get(number.checked_sub(1)?)?;
        if !closed {
            return Some(Part {
                empty: true,
                ..Part::default()
            });
        }
        let (after, start) = (self.at, self.chars.len());
        self.at = open;
        let empty = self.atom()?.empty;
        self.at = after;
        // One character, or one text of any length. The group has settled on it, so it is read in
        // one way.
        let short = self.chars.len() == start + 1 && !self.next.contains(&(start, start));
        let read = self.chars[start..].iter();
        let read = read.fold(Chars::NONE, |all, set| all.or(*set));
        let part = self.leaf(read)?;
        if !short {
            self.next.insert((part.first[0], part.first[0]));
        }
        Some(Part { empty, ..part })
    }

    /// The part after a backslash.
    fn escape(&mut self) -> Option<Chars> {
        let c = self.peek()?;
        self.at += 1;
        if let Some(set) = Chars::class(c) {
            return Some(set);
        }
        Some(match c {
            'n' => Chars::one('\n'),
            'r' => Chars::one('\r'),
            't' => Chars::one('\t'),
            'f' => Chars::one('\u{c}'),
            'v' => Chars::one('\u{b}'),
            '0' => Chars::one('\0'),
            'u' if self.eat('{') => {
                let mut hex = String::new();
                while !self.eat('}') {
                    hex.push(self.peek()?);
                    self.at += 1;
                }
                self.code = char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?;
                Chars::one(self.code)
            }
            'x' | 'u' => {
                let n = if c == 'x' { 2 } else { 4 };
                let hex: String = self.text.get(self.at..self.at + n)?.iter().collect();
                self.at += n;
                self.code = char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?;
                Chars::one(self.code)
            }
            'p' | 'P' => {
                if !self.eat('{') {
                    return None;
                }
                let mut name = String::new();
                while !self.eat('}') {
                    name.push(self.peek()?);
                    self.at += 1;
                }
                let set = Chars::property(&name)?;
                if c == 'p' {
                    set
                } else {
                    set.not()
                }
            }
            c if c.is_ascii_alphanumeric() => return None,
            c => Chars::one(c),
        })
    }

    /// One entry of a `[…]` set, or one end of a range such as `\x21-\x7E`.
    fn set_char(&mut self, c: char) -> Option<Chars> {
        if c != '\\' {
            self.code = c;
            return Some(Chars::one(c));
        }
        if self.eat('b') {
            return Some(Chars::one('\u{8}'));
        }
        self.escape()
    }

    /// The part after `[`.
    fn set(&mut self) -> Option<Chars> {
        let negated = self.eat('^');
        let mut set = Chars::NONE;
        while !self.eat(']') {
            let c = self.peek()?;
            self.at += 1;
            let low = self.set_char(c)?;
            let (from, low_code) = (self.at, self.code);
            if let (Some(a), true) = (low.only(), self.eat('-')) {
                let end = self.peek()?;
                if end != ']' {
                    self.at += 1;
                    if let Some(b) = self.set_char(end)?.only() {
                        let a = if a.is_ascii() { a } else { low_code };
                        let b = if b.is_ascii() { b } else { self.code };
                        set = set.or(Chars::range(a, b));
                        continue;
                    }
                }
                self.at = from; // the `-` stands for itself
            }
            set = set.or(low);
        }
        Some(if negated { set.not() } else { set })
    }
}

/// Whether some loop in `pattern` can read one text in two ways. `None` when the pattern uses
/// syntax this test does not model or is too large. A loop at the end, as in `(a+)+`, does not
/// count: nothing after it can fail, so the engine never tries a second reading.
pub(crate) fn loops_are_ambiguous(pattern: &str) -> Option<bool> {
    let text: Vec<char> = pattern.chars().collect();
    let mut b = Builder {
        text: &text,
        at: 0,
        chars: Vec::new(),
        banned: Vec::new(),
        ban: None,
        tested: HashSet::new(),
        next: HashSet::new(),
        doubled: Vec::new(),
        groups: Vec::new(),
        guards: Vec::new(),
        code: '\0',
    };
    let whole = b.either()?;
    if b.at != text.len() {
        return None;
    }
    let mut done = vec![false; b.chars.len()];
    for end in whole.last {
        done[end] = !b.tested.contains(&end);
    }
    if b.doubled.iter().any(|(l, _)| !done[*l]) {
        return Some(true);
    }
    let n = b.chars.len();
    let mut after = vec![Vec::new(); n];
    for &(l, f) in b.next.iter().filter(|(l, f)| !done[*l] && !done[*f]) {
        after[l].push(f);
    }
    b.split_guarded(&mut after)?;
    let n = after.len();
    // Walk two readers over the same text. They must split up and meet again in one loop.
    let pairs = |p: usize, q: usize| {
        let (after, chars) = (&after, &b.chars);
        let banned = b.banned[p] | b.banned[q];
        after[p].iter().flat_map(move |&x| {
            let read = Chars(chars[x].0 & !banned, chars[x].1);
            after[q]
                .iter()
                .filter(move |&&y| read.meets(chars[y]))
                .map(move |&y| (x, y))
        })
    };
    let mut ahead: HashMap<(usize, usize), Vec<(usize, usize)>> = HashMap::new();
    let mut back: HashMap<(usize, usize), Vec<(usize, usize)>> = HashMap::new();
    let mut todo: Vec<(usize, usize)> = (0..n).map(|p| (p, p)).collect();
    let mut seen: HashSet<(usize, usize)> = todo.iter().copied().collect();
    let mut edges = 0;
    while let Some(at) = todo.pop() {
        for to in pairs(at.0, at.1) {
            edges += 1;
            if edges > MAX_PAIR_EDGES {
                return None;
            }
            ahead.entry(at).or_default().push(to);
            back.entry(to).or_default().push(at);
            if seen.insert(to) {
                todo.push(to);
            }
        }
    }
    // The walks that split up and meet again form a loop through `(p, p)` and a pair of two places.
    // Loops are found as strongly connected parts, in two passes over the steps.
    let mut order = Vec::with_capacity(seen.len());
    let mut entered = HashSet::new();
    for &start in &seen {
        let mut path = vec![(start, false)];
        while let Some((at, left)) = path.pop() {
            if left {
                order.push(at);
            } else if entered.insert(at) {
                path.push((at, true));
                path.extend(ahead.get(&at).into_iter().flatten().map(|&to| (to, false)));
            }
        }
    }
    let mut placed = HashSet::new();
    Some(order.into_iter().rev().any(|start| {
        let (mut same, mut split) = (false, false);
        let mut todo = vec![start];
        while let Some(at) = todo.pop() {
            if placed.insert(at) {
                same |= at.0 == at.1;
                split |= at.0 != at.1;
                todo.extend(back.get(&at).into_iter().flatten());
            }
        }
        same && split
    }))
}

#[cfg(test)]
mod tests {
    use super::loops_are_ambiguous;

    #[test]
    fn only_a_loop_with_two_readings_is_ambiguous() {
        for bad in [
            r"([a-z]+)+$",
            r"(a|aa)+$",
            r"([a-z]+)+\b",
            r"(\w|\d)*$",
            r"(\w+\s*)+$",
            r"(\s*x\s*)*y",
            r"(?:[-*>]\s*|\s+)*\s*z(\d|\d\d)+",
            r"^(?:\w+\.?)+$",
            r"(.*,)*x",
            r"(a{1,3}){2,}b",
            r"(?:[^)]{0,400}\s*)*;",
            r"^([^-]+)-(\?[\x21-\x7E]*)*$",
            r"(?:-[+--]*)*$",
            r"(?:\u00e9[\u0080-\uffff]*)*$",
            r"^[a-z]+([a-z0-9]{1,8})*$",
            r"^(\p{L}+\p{M}*)+$",
            r"(['\x22])((?:\\.|(?!\1).)*)\1",
            r"(?:<<[\w$.:-]{1,120}>>|[^\s/?#@:])*:",
            r"(?:(?!ac)\w|ab)*$",
            r"(?:(?!\p{Lu})\w|a)*$",
            r"(?:(?<=\n)[a-z]+:[^\n]*|[a-z\n])*end",
            r"(?:(\w+)+\b|-)*",
            r"(\w)(?:\1+)+$",
            r"^(?:<\?(?:[^?]|\?(?!x))*\?>)*<svg",
            r"^(?:<!--(?:[^-]|-(?!-x))*-->)*<svg",
            r"(?:-(?!a)|[^b])*$",
            r"(?:[\ue000-\uf8ff]|[\u00a0-\uffef])*$",
            r"^([-=*_])(\s*\1*){2,}\s*$",
            r"(?:\p{Emoji_Modifier}|[\u{1F3FB}-\u{1F3FF}])*$",
        ] {
            assert_eq!(loops_are_ambiguous(bad), Some(true), "{bad}");
        }
        for good in [
            r"^(?:public\s+|static\s+|final\s+)*(class|enum)\s+(\w+)",
            r"\w+(?:\.\w+)*\s*\(",
            r"^(?:[a-z-]+:[;\s]*)+$",
            r"/^application\/json(;\s*[a-zA-Z0-9\-]+\=([^;]+))*$/",
            r"(?:\/\/[^\n]*\n\s*)*x",
            r"([^,]*,)*x",
            r"(\?[\x40-\x7E]*)*$",
            r"(a[\w-]b)*$",
            r"[a-z]+\d+",
            r"(?:\w+=\S+\s+)*(?:sudo\s+)?cat",
            r"(?:final\s+)*(?:@\w+(?:\([^)]{0,400}\))?\s+)*(?!class\b)\w+\(",
            r"([a-z]+)+",
            r"^a|(?:[ \t]*[\r\n]+[ \t]*)+",
            r"^[a-z]{2,3}(-[a-z0-9]{2,8})*$",
            r"^[\p{L}\p{N}]+(?:[._][\p{L}\p{N}]+)+$",
            r"^(?:\p{L}|\p{N}|\p{M})+$",
            r"([*_]{1,2})?\w+(-+\w+)*\1$",
            r"(a)\1+$",
            r"(?<=a)b+$",
            r"(//(?:<<[\w$.:-]{1,120}>>|(?!<<)[^\s/?#@:])*:)([^\s/?#@]+)(?=@)",
            r"(?:(?!ab)\w|ab)*$",
            r"(?:(?!\*)[^\n]|\*x)*$",
            r"(?:(?<=\n)[a-z]+:[^\n]*|[a-z\n])*(?:end)?",
            r"(.{3,}?)\1{5,}$",
            r"^(?:\s|<\?(?:[^?]|\?(?!>))*\?>|<!--(?:[^-]|-(?!->))*-->)*<svg",
            r"^(\p{Sc}?)(\d+(?:(?:[.,]|[\s'](?=\d{3}(?!\d)))\d+)*)$",
            r"(?:[a-z\u00a0-\ud7ff\uf900-\uffef]|%[\da-f]{2}|[\ue000-\uf8ff]|\/|\?)*$",
            r"^\s{0,3}([-=*_])(\s*\1){2,}\s*$",
            r"^\p{ExtPict}(?:\p{EMod}|\uFE0F)*(?:\u200D\p{ExtPict}(?:\p{EMod}|\uFE0F)*)+$",
            r"^\u{1F3F4}[\u{E0020}-\u{E007E}]+\u{E007F}$",
        ] {
            assert_eq!(loops_are_ambiguous(good), Some(false), "{good}");
        }
        assert_eq!(loops_are_ambiguous(r"(?<n>a)\k<n>"), None);
        assert_eq!(loops_are_ambiguous(r"\p{Emoji}+"), None);
        assert_eq!(loops_are_ambiguous(r"^(?!(a+)+c)b"), Some(true));
    }
}
