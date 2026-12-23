//! Which characters Go code lets through: a loop over a text that keeps, drops or refuses single
//! characters, `strings.Map`, and small functions that judge one character. The code is run for
//! each character that matters.

use super::super::eval::{is_guess, AbstractValue, Env, CWE_MASK_PATH, GUESSED};
use super::super::polyglot::{PolyEvaluator, PolyLang};
use super::super::polyglot_detectors::{is_plain_ident, parse_poly_string};
use super::super::url_safety::{FULLY_CHECKED, NO_PARENT_STEP, ONE_SEGMENT, URL_CHECKED};
use super::{lock, Accepted, Decides, GoHome, Place, Signature};
use std::collections::HashMap;
use std::sync::Arc;
use tree_sitter::Node;

/// Characters with a meaning in paths, addresses, markup or commands, and a few plain ones.
const TRIED: [char; 45] = [
    '/', '\\', '.', ':', '<', '>', '"', '\'', '&', '`', ' ', '=', '\r', '\n', '\t', '\0', ';', '|',
    '$', '(', ')', '{', '}', '[', ']', '*', '?', '%', '#', '@', ',', '+', '!', '~', '^', '_', '-',
    '0', '9', 'a', 'f', 'z', 'A', 'Z', '\u{e9}',
];

/// What a text is safe for when only `kept` and characters nobody tried can be in it.
fn kept_mask(kept: &[char]) -> u32 {
    let is_plain = |c: &char| c.is_alphanumeric() || matches!(c, '_' | '-');
    let has = |c: char| kept.contains(&c);
    let (slash, dot) = (has('/') || has('\\'), has('.'));
    let mut mask = 0;
    if !slash {
        mask |= ONE_SEGMENT;
    }
    if !dot {
        mask |= NO_PARENT_STEP;
    }
    if !slash && !dot {
        mask |= CWE_MASK_PATH;
    }
    if kept.iter().all(is_plain) {
        mask |= FULLY_CHECKED;
    } else if kept.iter().all(|c| is_plain(c) || matches!(c, '.' | ':')) {
        // A host can be written with these.
        let open = if dot { CWE_MASK_PATH } else { 0 };
        mask |= FULLY_CHECKED & !(URL_CHECKED | open);
    }
    mask
}

/// The statements of a block, a function body or one arm of a `switch`.
fn statements(block: Node<'_>) -> Vec<Node<'_>> {
    let mut found = Vec::new();
    let mut cursor = block.walk();
    for node in block.named_children(&mut cursor) {
        match node.kind() {
            "statement_list" => found.extend(statements(node)),
            "comment" => {}
            _ => found.push(node),
        }
    }
    found
}

fn children(node: Option<Node<'_>>) -> Vec<Node<'_>> {
    let Some(node) = node else {
        return Vec::new();
    };
    let mut cursor = node.walk();
    let found = node.named_children(&mut cursor).collect();
    found
}

/// A `break` or `goto` can end the loop before the last character.
fn stops_early(body: Node<'_>) -> bool {
    children(Some(body))
        .into_iter()
        .any(|node| match node.kind() {
            "break_statement" | "goto_statement" | "labeled_statement" => true,
            "expression_switch_statement" | "for_statement" | "func_literal" => {
                // Their own `break` stays inside.
                has_label(node)
            }
            _ => stops_early(node),
        })
}

/// `break outer`, `goto end`
fn has_label(node: Node<'_>) -> bool {
    matches!(node.kind(), "label_name" | "goto_statement")
        || children(Some(node)).into_iter().any(has_label)
}

/// The character in `'/'`, `'\n'` or `'\x2f'`.
fn rune_literal(text: &str) -> Option<char> {
    let inner = text.strip_prefix('\'')?.strip_suffix('\'')?;
    let Some(escape) = inner.strip_prefix('\\') else {
        return single(inner);
    };
    match escape {
        "n" => Some('\n'),
        "r" => Some('\r'),
        "t" => Some('\t'),
        "v" => Some('\u{b}'),
        "f" => Some('\u{c}'),
        "a" => Some('\u{7}'),
        "b" => Some('\u{8}'),
        "\\" => Some('\\'),
        "'" => Some('\''),
        _ => {
            let code = escape.strip_prefix(['x', 'u', 'U'])?;
            char::from_u32(u32::from_str_radix(code, 16).ok()?)
        }
    }
}

/// The only character of `text`.
fn single(text: &str) -> Option<char> {
    let mut chars = text.chars();
    chars.next().filter(|_| chars.next().is_none())
}

fn compact(text: &str) -> String {
    text.chars().filter(|c| !c.is_whitespace()).collect()
}

/// How a run of statements ended.
#[derive(Clone, Copy, PartialEq, Eq)]
enum End {
    /// After its last statement, or not the same way for every branch.
    Falls,
    /// `continue`
    Round,
    /// `break`
    Break,
    /// `return`
    Leaves,
}

/// The expressions that hold the character being tried, or another one that is known.
#[derive(Clone)]
struct Scene {
    vars: Vec<(String, char)>,
}

impl Scene {
    fn set(&mut self, name: &str, value: Option<char>) {
        self.vars.retain(|(known, _)| known != name);
        self.vars.extend(value.map(|c| (name.to_owned(), c)));
    }
}

/// A returned value.
struct Returned {
    truth: Option<bool>,
    character: Option<char>,
    /// `-1`, which makes `strings.Map` drop the character.
    drops: bool,
}

/// Everything that can happen to one character.
#[derive(Default)]
struct Seen {
    /// Characters added to a variable. `None` is something the reader can't tell.
    added: Vec<(String, Option<char>)>,
    returned: Vec<Returned>,
    /// Some way through the statements goes on with the next character.
    passes: bool,
    /// There was a loop inside, which is read on its own.
    nested: bool,
    /// There was code the reader doesn't know.
    lost: bool,
}

struct Reader<'t> {
    source: &'t str,
    home: Option<&'t GoHome>,
}

impl<'t> Reader<'t> {
    fn text(&self, node: Node<'_>) -> &'t str {
        self.source.get(node.byte_range()).unwrap_or("")
    }

    fn field_text(&self, node: Node<'_>, field: &str) -> &'t str {
        node.child_by_field_name(field).map_or("", |n| self.text(n))
    }

    fn run(&self, nodes: &[Node<'_>], scene: &mut Scene, seen: &mut Seen) -> End {
        for node in nodes {
            let end = self.step(*node, scene, seen);
            if end != End::Falls {
                return end;
            }
        }
        End::Falls
    }

    fn step(&self, node: Node<'_>, scene: &mut Scene, seen: &mut Seen) -> End {
        match node.kind() {
            "comment" | "empty_statement" | "inc_statement" | "dec_statement"
            | "var_declaration" => End::Falls,
            "block" | "statement_list" => self.run(&statements(node), scene, seen),
            "expression_statement" => self.run(&children(Some(node)), scene, seen),
            "return_statement" => {
                let values = match children(Some(node)).as_slice() {
                    [list] if list.kind() == "expression_list" => children(Some(*list)),
                    other => other.to_vec(),
                };
                let value = values.first().copied();
                seen.returned.push(Returned {
                    truth: value.and_then(|v| self.truth(v, scene)),
                    character: value.and_then(|v| self.character(v, scene)),
                    drops: value.is_some_and(|v| self.text(v) == "-1"),
                });
                End::Leaves
            }
            "continue_statement" => {
                seen.passes = true;
                End::Round
            }
            "break_statement" => End::Break,
            "if_statement" => {
                if let Some(first) = node.child_by_field_name("initializer") {
                    self.step(first, scene, seen);
                }
                let arm = |field| {
                    let arm: Option<Node<'_>> = node.child_by_field_name(field);
                    arm.into_iter().collect::<Vec<_>>()
                };
                let test = node.child_by_field_name("condition");
                let arms = match test.and_then(|test| self.truth(test, scene)) {
                    Some(true) => vec![arm("consequence")],
                    Some(false) => vec![arm("alternative")],
                    None => vec![arm("consequence"), arm("alternative")],
                };
                self.branches(&arms, scene, seen)
            }
            "expression_switch_statement" => self.choose(node, scene, seen),
            "short_var_declaration" | "assignment_statement" => {
                self.assign(node, scene, seen);
                End::Falls
            }
            "call_expression" => {
                self.call(node, scene, seen);
                End::Falls
            }
            "for_statement" => {
                seen.nested = true;
                End::Falls
            }
            _ => {
                seen.lost = true;
                End::Falls
            }
        }
    }

    /// Runs every arm that may be taken. Afterwards only what holds in all of them is known.
    fn branches(&self, arms: &[Vec<Node<'_>>], scene: &mut Scene, seen: &mut Seen) -> End {
        let before = scene.clone();
        let mut end = None;
        for (index, arm) in arms.iter().enumerate() {
            let mut own = before.clone();
            let own_end = self.run(arm, &mut own, seen);
            end = match end {
                Some(other) if other != own_end => Some(End::Falls),
                _ => Some(own_end),
            };
            if index == 0 {
                *scene = own;
            } else {
                scene.vars.retain(|var| own.vars.contains(var));
            }
        }
        end.unwrap_or(End::Falls)
    }

    fn choose(&self, node: Node<'_>, scene: &mut Scene, seen: &mut Seen) -> End {
        if let Some(first) = node.child_by_field_name("initializer") {
            self.step(first, scene, seen);
        }
        seen.lost |= self.text(node).contains("fallthrough");
        let subject = node.child_by_field_name("value");
        let mut arms = Vec::new();
        let mut fallback = Vec::new();
        let mut certain = false;
        for case in children(Some(node)) {
            let test = case.child_by_field_name("value");
            let mut body = statements(case);
            body.retain(|part| Some(part.id()) != test.map(|test| test.id()));
            match case.kind() {
                "default_case" => fallback = body,
                "expression_case" if !certain => {
                    let hit = self.case_hits(test, subject, scene);
                    certain = hit == Some(true);
                    if hit != Some(false) {
                        arms.push(body);
                    }
                }
                _ => {}
            }
        }
        if !certain {
            arms.push(fallback);
        }
        match self.branches(&arms, scene, seen) {
            End::Break => End::Falls,
            end => end,
        }
    }

    /// `case '-', '_':` or `case r == '/':`
    fn case_hits(
        &self,
        test: Option<Node<'_>>,
        subject: Option<Node<'_>>,
        scene: &Scene,
    ) -> Option<bool> {
        let mut all_known = true;
        for value in children(test) {
            let hit = match subject {
                Some(subject) => self
                    .number(subject, scene)
                    .zip(self.number(value, scene))
                    .map(|(a, b)| a == b),
                None => self.truth(value, scene),
            };
            if hit == Some(true) {
                return hit;
            }
            all_known &= hit.is_some();
        }
        all_known.then_some(false)
    }

    /// Whether the condition `node` holds.
    fn truth(&self, node: Node<'_>, scene: &Scene) -> Option<bool> {
        match node.kind() {
            "true" => Some(true),
            "false" => Some(false),
            "parenthesized_expression" => self.truth(node.named_child(0)?, scene),
            "unary_expression" if self.text(node).starts_with('!') => {
                Some(!self.truth(node.child_by_field_name("operand")?, scene)?)
            }
            "binary_expression" => {
                let left = node.child_by_field_name("left")?;
                let right = node.child_by_field_name("right")?;
                let op = self.field_text(node, "operator");
                if matches!(op, "&&" | "||") {
                    let decided = op == "||";
                    return match (self.truth(left, scene), self.truth(right, scene)) {
                        (Some(a), _) if a == decided => Some(decided),
                        (_, Some(b)) if b == decided => Some(decided),
                        (Some(_), Some(_)) => Some(!decided),
                        _ => None,
                    };
                }
                let (a, b) = (self.number(left, scene)?, self.number(right, scene)?);
                match op {
                    "==" => Some(a == b),
                    "!=" => Some(a != b),
                    "<" => Some(a < b),
                    "<=" => Some(a <= b),
                    ">" => Some(a > b),
                    ">=" => Some(a >= b),
                    _ => None,
                }
            }
            "call_expression" => self.asked(node, scene),
            _ => None,
        }
    }

    /// The value of a character, a number, or `strings.IndexByte("abc", c)`.
    fn number(&self, node: Node<'_>, scene: &Scene) -> Option<i64> {
        if let Some(c) = self.character(node, scene) {
            return Some(i64::from(u32::from(c)));
        }
        let text = self.text(node);
        match node.kind() {
            "parenthesized_expression" => self.number(node.named_child(0)?, scene),
            "int_literal" => match text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
                Some(hex) => i64::from_str_radix(hex, 16).ok(),
                None => text.parse().ok(),
            },
            "unary_expression" => text.strip_prefix('-')?.trim().parse().ok().map(|n: i64| -n),
            "call_expression" => {
                let args = children(node.child_by_field_name("arguments"));
                let is_search = matches!(
                    self.field_text(node, "function"),
                    "strings.IndexByte" | "strings.IndexRune" | "strings.Index"
                );
                let [list, one] = args.as_slice() else {
                    return None;
                };
                let list = parse_poly_string(self.text(*list)).filter(|_| is_search)?;
                let at = list.find(self.character(*one, scene)?);
                Some(at.map_or(-1, |at| at as i64))
            }
            _ => None,
        }
    }

    /// The one character an expression stands for.
    fn character(&self, node: Node<'_>, scene: &Scene) -> Option<char> {
        let text = self.text(node);
        match node.kind() {
            "rune_literal" => return rune_literal(text),
            "interpreted_string_literal" | "raw_string_literal" => {
                return single(&parse_poly_string(text)?);
            }
            "call_expression" | "type_conversion_expression" => {
                let callee = text.split('(').next()?;
                let args = children(node.child_by_field_name("arguments"));
                let inner = args.first().copied();
                let inner = inner.or_else(|| node.child_by_field_name("operand"))?;
                let c = self.character(inner, scene).filter(|_| args.len() < 2)?;
                return match callee {
                    "byte" | "rune" | "string" | "uint8" | "int32" => Some(c),
                    "unicode.ToLower" => c.to_lowercase().next(),
                    "unicode.ToUpper" => c.to_uppercase().next(),
                    _ => None,
                };
            }
            _ => {}
        }
        let name = compact(text);
        let known = scene.vars.iter().find(|(var, _)| *var == name);
        known.map(|(_, c)| *c)
    }

    /// What a function says about one character.
    fn asked(&self, call: Node<'_>, scene: &Scene) -> Option<bool> {
        let callee = self.field_text(call, "function");
        let args = children(call.child_by_field_name("arguments"));
        if let [list, one] = args.as_slice() {
            let is_search = matches!(callee, "strings.ContainsRune" | "strings.Contains");
            let list = parse_poly_string(self.text(*list)).filter(|_| is_search)?;
            return Some(list.contains(self.character(*one, scene)?));
        }
        let c = match args.as_slice() {
            [only] => self.character(*only, scene)?,
            _ => return None,
        };
        match callee {
            "unicode.IsLetter" => Some(c.is_alphabetic()),
            "unicode.IsUpper" => Some(c.is_uppercase()),
            "unicode.IsLower" => Some(c.is_lowercase()),
            "unicode.IsDigit" | "unicode.IsNumber" => Some(c.is_numeric()),
            "unicode.IsSpace" => Some(c.is_whitespace()),
            "unicode.IsControl" => Some(c.is_control()),
            "unicode.IsPrint" | "unicode.IsGraphic" => Some(!c.is_control()),
            "unicode.IsPunct" => Some(c.is_ascii_punctuation() && !"$+<=>^`|~".contains(c)),
            _ => {
                let place = self.home?.place(callee, |_| None)?;
                self.home?.accepted(&place).get(&c).copied()
            }
        }
    }

    fn assign(&self, node: Node<'_>, scene: &mut Scene, seen: &mut Seen) {
        let targets = children(node.child_by_field_name("left"));
        let values = children(node.child_by_field_name("right"));
        for (index, target) in targets.iter().enumerate() {
            let name = compact(self.text(*target));
            let value = values
                .get(index)
                .copied()
                .filter(|_| targets.len() == values.len());
            let Some(value) = value else {
                scene.set(&name, None);
                seen.added.push((name, None));
                continue;
            };
            if self.field_text(node, "operator") == "+=" {
                self.add(&name, value, scene, seen);
                continue;
            }
            let character = self.character(value, scene);
            scene.set(&name, character);
            if character.is_some() {
                continue;
            }
            let args = children(value.child_by_field_name("arguments"));
            let is_append = self.field_text(value, "function") == "append";
            match args.split_first() {
                Some((list, items)) if is_append && compact(self.text(*list)) == name => {
                    for item in items {
                        self.add(&name, *item, scene, seen);
                    }
                }
                _ => seen.added.push((name, None)),
            }
        }
    }

    /// `target` gets `value` at its end.
    fn add(&self, target: &str, value: Node<'_>, scene: &Scene, seen: &mut Seen) {
        let literal = Some(value).filter(|v| v.kind().ends_with("string_literal"));
        if let Some(text) = literal.and_then(|v| parse_poly_string(self.text(v))) {
            let pieces = text.chars().map(|c| (target.to_owned(), Some(c)));
            seen.added.extend(pieces);
            return;
        }
        let piece = self.character(value, scene);
        seen.added.push((target.to_owned(), piece));
    }

    /// `b.WriteRune(r)`, `copy(dst, s)`, `fmt.Fprintf(&b, "%c", r)`
    fn call(&self, call: Node<'_>, scene: &Scene, seen: &mut Seen) {
        let callee = self.field_text(call, "function");
        let args = children(call.child_by_field_name("arguments"));
        if let Some((owner, method)) = callee.rsplit_once('.') {
            match (method, args.as_slice()) {
                ("WriteRune" | "WriteByte" | "WriteString", [only]) => {
                    self.add(owner, *only, scene, seen);
                    return;
                }
                _ => seen.added.push((owner.to_owned(), None)),
            }
        }
        for arg in args {
            let name = self.text(arg).trim_start_matches('&');
            seen.added.push((name.to_owned(), None));
        }
    }
}

impl GoHome {
    /// What the yes-or-no function at `place` answers for each character. A character is missing
    /// when the answer depends on something else.
    fn accepted(&self, place: &Place) -> Arc<Accepted> {
        let key = (place.folder.clone(), place.name.clone(), self.depth);
        if let Some(known) = lock(&self.project.accepted).get(&key) {
            return Arc::clone(known);
        }
        let found = self.open(place, |function, source, _, home| {
            let signature = Signature::of(function, source);
            let ([(param, _)], Decides::Bool) = (signature.params.as_slice(), signature.decides)
            else {
                return None;
            };
            let reader = Reader {
                source,
                home: Some(&home),
            };
            let body = statements(function.child_by_field_name("body")?);
            let mut answers = Accepted::new();
            for c in TRIED {
                let mut seen = Seen::default();
                let mut scene = Scene {
                    vars: vec![(param.clone(), c)],
                };
                let end = reader.run(&body, &mut scene, &mut seen);
                let first = seen.returned.first().and_then(|r| r.truth);
                let agree = seen.returned.iter().all(|r| r.truth == first);
                let is_read = !seen.lost && !seen.nested && end == End::Leaves;
                if let Some(answer) = first.filter(|_| agree && is_read) {
                    answers.insert(c, answer);
                }
            }
            Some(answers)
        });
        let found = Arc::new(found.unwrap_or_default());
        lock(&self.project.accepted).insert(key, Arc::clone(&found));
        found
    }
}

impl<'a> PolyEvaluator<'a> {
    /// The value of `strings.Map(func(r rune) rune { … }, text)` when the function drops or
    /// replaces characters that matter.
    pub(super) fn mapped_go_text(
        &self,
        call: Node<'a>,
        text: &AbstractValue,
    ) -> Option<AbstractValue> {
        let function = *children(call.child_by_field_name("arguments")).first()?;
        let mask = if function.kind() == "func_literal" {
            mapped_mask(function, self.source, self.file_ctx.go.as_ref())?
        } else {
            let home = self.file_ctx.go.as_ref()?;
            let place = home.place(self.text(function), |_| None)?;
            home.open(&place, |function, source, _, home| {
                mapped_mask(function, source, Some(&home))
            })?
        };
        (mask != 0).then(|| input_like(text).with_sanitized(mask))
    }

    /// After `for _, r := range text { … }`: what the characters left in `text`, or copied from
    /// it into another variable, are safe for.
    pub(in crate::verifier) fn note_go_characters(
        &self,
        node: Node<'a>,
        before: &Env,
        env: &mut Env,
    ) {
        if self.lang != PolyLang::Go {
            return;
        }
        let Some((text, elements)) = self.go_walked_text(node) else {
            return;
        };
        let value = before.get_var(text);
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        if !value.is_any_tainted() {
            return;
        }
        let reader = Reader {
            source: self.source,
            home: self.file_ctx.go.as_ref(),
        };
        let nodes = statements(body);
        let mut left = Vec::new();
        let mut lost = false;
        let mut added: HashMap<String, Option<Vec<char>>> = HashMap::new();
        for c in TRIED {
            let mut seen = Seen::default();
            let mut scene = Scene {
                vars: elements.iter().map(|name| (name.clone(), c)).collect(),
            };
            let end = reader.run(&nodes, &mut scene, &mut seen);
            if end != End::Leaves || seen.passes || seen.lost {
                left.push(c);
            }
            lost |= seen.lost || seen.nested;
            for (target, piece) in seen.added {
                let kept = added.entry(target).or_insert_with(|| Some(Vec::new()));
                match piece {
                    Some(piece) => kept.iter_mut().for_each(|list| list.push(piece)),
                    None => *kept = None,
                }
            }
        }
        let changed = added.contains_key(text);
        if !changed && !stops_early(body) {
            env.mark_checked(text, kept_mask(&left));
        }
        let body = self.text(body);
        for (target, kept) in added {
            let Some(kept) = kept.filter(|_| !lost && is_plain_ident(&target)) else {
                continue;
            };
            let write = format!("{target}.Write");
            let elsewhere = self.fn_text.matches(&write).count() != body.matches(&write).count()
                || self.fn_text.contains(&format!("&{target}"));
            let mask = kept_mask(&kept);
            if mask != 0 && !elsewhere && !before.get_var(&target).is_any_tainted() {
                env.vars
                    .insert(target, input_like(&value).with_sanitized(mask));
            }
        }
    }

    /// The variable a loop reads character by character, and the expressions for the character.
    fn go_walked_text(&self, node: Node<'a>) -> Option<(&'a str, Vec<String>)> {
        let clause = children(Some(node))
            .into_iter()
            .find(|n| matches!(n.kind(), "range_clause" | "for_clause"))?;
        let part = |field| {
            let part: Option<Node<'a>> = clause.child_by_field_name(field);
            part.map_or("", |n| self.text(n))
        };
        if clause.kind() == "for_clause" {
            let index = part("initializer").split(":=").next()?.trim();
            let test = part("condition").split_once('<')?.1.trim();
            let text = test.strip_prefix("len(")?.strip_suffix(')')?;
            let body = compact(self.text(node.child_by_field_name("body")?));
            let from_start = compact(part("initializer")) == format!("{index}:=0")
                && compact(part("condition")) == format!("{index}<len({text})")
                && compact(part("update")) == format!("{index}++");
            let moved = ["++", "--", "=", "+=", "-="]
                .iter()
                .any(|op| assigns(&body, index, op));
            return (from_start && !moved && is_plain_ident(text))
                .then(|| (text, vec![format!("{text}[{index}]")]));
        }
        let text = part("right").trim();
        let text = ["[]byte(", "[]rune("]
            .iter()
            .find_map(|start| text.strip_prefix(start)?.strip_suffix(')'))
            .unwrap_or(text);
        let names: Vec<&str> = part("left").split(',').map(str::trim).collect();
        let index = names.first().map(|index| format!("{text}[{index}]"));
        let element = names.get(1).map(|name| (*name).to_owned());
        let elements = element.into_iter().chain(index).collect();
        is_plain_ident(text).then_some((text, elements))
    }
}

/// `i+=2` in code without spaces, but not `i==2`.
fn assigns(code: &str, name: &str, op: &str) -> bool {
    let statement = format!("{name}{op}");
    code.match_indices(&statement).any(|(at, _)| {
        let is_word = |c: char| c.is_alphanumeric() || c == '_';
        !code[..at].ends_with(is_word) && !code[at + statement.len()..].starts_with('=')
    })
}

/// Input as open as `value`, without what was known about its old text.
fn input_like(value: &AbstractValue) -> AbstractValue {
    if is_guess(value) {
        AbstractValue::Sanitized(GUESSED)
    } else {
        AbstractValue::Tainted
    }
}

/// What the result of `strings.Map` with this function is safe for.
fn mapped_mask(function: Node<'_>, source: &str, home: Option<&GoHome>) -> Option<u32> {
    let signature = Signature::of(function, source);
    let [(param, _)] = signature.params.as_slice() else {
        return None;
    };
    let reader = Reader { source, home };
    let body = statements(function.child_by_field_name("body")?);
    let mut kept = Vec::new();
    for c in TRIED {
        let mut seen = Seen::default();
        let mut scene = Scene {
            vars: vec![(param.clone(), c)],
        };
        let end = reader.run(&body, &mut scene, &mut seen);
        if seen.lost || seen.nested || end != End::Leaves {
            return None;
        }
        for returned in seen.returned.iter().filter(|returned| !returned.drops) {
            kept.push(returned.character?);
        }
    }
    Some(kept_mask(&kept))
}
