//! Double free and use after free inside one C / C++ function.
//!
//! Follows what each local pointer may be: null, freed or live. A pointer that can only be null or
//! freed is reported where it is freed again, read through, handed to a call or returned. Anything
//! the walk cannot follow (an address that leaves the function, a jump to a label) counts as live.

use super::*;

const NULL: u8 = 1;
const FREED: u8 = 2;
const LIVE: u8 = 4;
const ANY: u8 = NULL | FREED | LIVE;

/// What each tracked pointer may be, by its number.
type State = Vec<u8>;

const MAX_STEPS: u32 = 40_000;

/// Library calls that read through a pointer they are given.
const READERS: &[&str] = &[
    "printf", "fprintf", "sprintf", "snprintf", "puts", "fputs", "fwrite", "write", "send",
    "strlen", "strcpy", "strncpy", "strcat", "strncat", "strcmp", "strncmp", "strdup", "strchr",
    "strstr", "memcpy", "memmove", "memcmp", "memset", "wcslen", "wcscpy", "wcscat", "wprintf",
    "realloc", "atoi", "atol",
];

pub(super) fn mentions(text: &str) -> bool {
    text.contains("free(") || text.contains("free (") || text.contains("delete")
}

/// Functions that free something and return a pointer: what they return may be freed.
pub(super) fn givers<'s>(functions: &c_flow::CFunctions<'_>, source: &'s str) -> Vec<&'s str> {
    let mut names: Vec<&str> = functions
        .values()
        .filter_map(|f| {
            let declarator = f.child_by_field_name("declarator")?;
            let name = declarator
                .child_by_field_name("declarator")
                .filter(|_| declarator.kind() == "pointer_declarator")?
                .child_by_field_name("declarator")?;
            let text = f.utf8_text(source.as_bytes()).ok().filter(|t| mentions(t));
            text.and(name.utf8_text(source.as_bytes()).ok())
        })
        .collect();
    names.sort_unstable();
    names
}

/// Reports for one function definition.
pub(super) fn check(
    function: Node<'_>,
    source: &str,
    functions: &c_flow::CFunctions<'_>,
) -> Vec<SinkObservation> {
    let mut walk = Walk {
        source,
        functions,
        scopes: vec![HashMap::new()],
        points_to: HashMap::new(),
        escaped: HashSet::new(),
        assigned: HashSet::new(),
        function_names: HashMap::new(),
        versions: Vec::new(),
        checked: HashMap::new(),
        returns: Vec::new(),
        results: HashMap::new(),
        ended: false,
        called_at: None,
        is_static: function.children(&mut function.walk()).any(|n| {
            n.kind() == "storage_class_specifier" && n.utf8_text(source.as_bytes()) == Ok("static")
        }),
        count: 0,
        quiet: 0,
        steps: 0,
        exits: Vec::new(),
        hits: Vec::new(),
    };
    let Some(body) = function.child_by_field_name("body") else {
        return Vec::new();
    };
    let mut state = State::new();
    let mut declarator = function.child_by_field_name("declarator");
    while let Some(d) = declarator {
        if d.kind() == "function_declarator" {
            if let Some(list) = d.child_by_field_name("parameters") {
                for p in list.named_children(&mut list.walk()) {
                    if let Some(d) = p.child_by_field_name("declarator") {
                        walk.declare(d, None, &mut state);
                    }
                }
            }
            break;
        }
        declarator = d.child_by_field_name("declarator");
    }
    walk.stmt(body, &mut state);
    if walk.steps >= MAX_STEPS {
        return Vec::new();
    }
    let Walk { hits, escaped, .. } = walk;
    let mut out: Vec<SinkObservation> = Vec::new();
    for (id, line, again) in hits {
        if escaped.contains(&id) || out.iter().any(|s| s.line == line) {
            continue;
        }
        out.push(if again {
            SinkObservation {
                line,
                cwe: "CWE-415",
                rule_id: "otto.verifier.c.double-free",
                message: "Memory is freed a second time.",
            }
        } else {
            SinkObservation {
                line,
                cwe: "CWE-416",
                rule_id: "otto.verifier.c.use-after-free",
                message: "Memory is used after it was freed.",
            }
        });
    }
    out
}

struct Walk<'s, 'f> {
    source: &'s str,
    functions: &'f c_flow::CFunctions<'f>,
    scopes: Vec<HashMap<String, usize>>,
    /// `T **p = &q`: `*p` is `q`.
    points_to: HashMap<usize, usize>,
    /// Pointers somebody else may change.
    escaped: HashSet<usize>,
    /// Pointers given another value, to tell a parameter from what the caller passed.
    assigned: HashSet<usize>,
    /// `void (*run)(char *) = start`
    function_names: HashMap<String, String>,
    /// How often each pointer changed.
    versions: Vec<u32>,
    /// By condition: what followed the last `if` on it.
    checked: HashMap<&'s str, Checked>,
    /// States at the `return`s of the calls being followed.
    returns: Vec<(Option<State>, u8)>,
    /// What followed calls gave back, by call.
    results: HashMap<usize, u8>,
    /// The call that was just followed does not come back.
    ended: bool,
    /// Line of the call that led out of the function being checked. Reports go there.
    called_at: Option<u64>,
    /// A `static` function that returns a freed pointer is reported where the result is used.
    is_static: bool,
    count: usize,
    /// Above 0 nothing is reported: the first pass over a loop.
    quiet: u32,
    steps: u32,
    /// States at the `break`s and `continue`s of each open loop or `switch`.
    exits: Vec<(Option<State>, Option<State>)>,
    /// (pointer, line, freed again)
    hits: Vec<(usize, u64, bool)>,
}

/// An `if` that is asked again with nothing changed goes the same way.
#[derive(Clone)]
struct Checked {
    block: usize,
    end: usize,
    versions: Vec<u32>,
    after: State,
    then: Option<State>,
    other: Option<State>,
}

/// How many calls deep a pointer is followed.
const MAX_CALLS: usize = 3;

fn join(a: &State, b: &State) -> State {
    (0..a.len().max(b.len()))
        .map(|i| a.get(i).unwrap_or(&ANY) | b.get(i).unwrap_or(&ANY))
        .collect()
}

fn join_into(slot: &mut Option<State>, state: &State) {
    *slot = Some(match slot.take() {
        Some(s) => join(&s, state),
        None => state.clone(),
    });
}

fn dangling(state: u8) -> bool {
    state & FREED != 0 && state & LIVE == 0
}

fn strip(mut node: Node<'_>) -> Node<'_> {
    loop {
        let inner = match node.kind() {
            "parenthesized_expression" => node.named_child(0),
            "cast_expression" => node.child_by_field_name("value"),
            _ => None,
        };
        match inner {
            Some(n) => node = n,
            None => return node,
        }
    }
}

impl<'s> Walk<'s, '_> {
    fn text(&self, node: Node<'_>) -> &'s str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }

    fn operator(&self, node: Node<'_>) -> &'s str {
        node.child_by_field_name("operator")
            .map_or("", |n| self.text(n))
    }

    fn lookup(&self, name: &str) -> Option<usize> {
        self.scopes.iter().rev().find_map(|s| s.get(name)).copied()
    }

    /// The tracked pointer `p` or `*pp` names.
    fn pointer(&self, node: Node<'_>) -> Option<usize> {
        let node = strip(node);
        match node.kind() {
            "identifier" => self.lookup(self.text(node)).filter(|id| *id != usize::MAX),
            "pointer_expression" if self.operator(node) == "*" => {
                let to = self.pointer(node.child_by_field_name("argument")?)?;
                self.points_to.get(&to).copied()
            }
            _ => None,
        }
    }

    fn get(&self, id: usize, state: &State) -> u8 {
        state.get(id).copied().unwrap_or(ANY)
    }

    fn set(&mut self, id: usize, value: u8, state: &mut State) {
        if state.len() <= id {
            state.resize(id + 1, ANY);
        }
        state[id] = value;
        if self.versions.len() <= id {
            self.versions.resize(id + 1, 0);
        }
        self.versions[id] += 1;
    }

    fn hit(&mut self, id: usize, node: Node<'_>, again: bool) {
        if self.quiet == 0 {
            let line = node.start_position().row as u64 + 1;
            self.hits.push((id, self.called_at.unwrap_or(line), again));
        }
    }

    fn used(&mut self, node: Node<'_>, state: &mut State) {
        if let Some(id) = self.pointer(node) {
            if dangling(self.get(id, state)) && self.quiet == 0 {
                self.hit(id, node, false);
                // Once is enough.
                self.set(id, ANY, state);
            }
        }
    }

    fn released(&mut self, node: Node<'_>, state: &mut State) {
        match self.pointer(node) {
            Some(id) => {
                if dangling(self.get(id, state)) {
                    self.hit(id, node, true);
                }
                self.set(id, FREED, state);
            }
            None => self.expr(node, state),
        }
    }

    fn value_of(&self, node: Node<'_>, state: &State) -> u8 {
        if let Some(id) = self.pointer(node) {
            return self.get(id, state);
        }
        let node = strip(node);
        match node.kind() {
            "null" => NULL,
            "call_expression" => self.results.get(&node.id()).copied().unwrap_or(LIVE),
            "conditional_expression" => ["consequence", "alternative"]
                .iter()
                .filter_map(|f| node.child_by_field_name(f))
                .fold(0, |acc, n| acc | self.value_of(n, state)),
            _ if matches!(self.text(node), "NULL" | "nullptr" | "0") => NULL,
            _ => LIVE,
        }
    }

    fn declare(&mut self, declarator: Node<'_>, value: Option<Node<'_>>, state: &mut State) {
        let Some(name) = extract_c_declarator_ident(declarator, self.source.as_bytes()) else {
            return;
        };
        let scope = |w: &mut Self, id: usize| {
            if let Some(s) = w.scopes.last_mut() {
                s.insert(name.clone(), id);
            }
        };
        let value = value.map(strip);
        let mut kind = declarator.kind();
        // `T *&name`
        let mut inner = declarator;
        while let Some(d) = inner
            .child_by_field_name("declarator")
            .or_else(|| inner.named_child(0))
        {
            if d.kind() == "reference_declarator" {
                kind = d.kind();
            }
            inner = d;
        }
        match kind {
            "pointer_declarator" => {
                let now = value.map_or(LIVE, |v| self.value_of(v, state));
                let target = value
                    .filter(|v| v.kind() == "pointer_expression" && self.operator(*v) == "&")
                    .and_then(|v| v.child_by_field_name("argument"))
                    .and_then(|v| self.pointer(v));
                let id = self.count;
                self.count += 1;
                scope(self, id);
                self.set(id, now, state);
                if let Some(target) = target {
                    self.points_to.insert(id, target);
                }
            }
            // Another name for the same pointer.
            "reference_declarator" => {
                let id = value.and_then(|v| self.pointer(v)).unwrap_or(usize::MAX);
                scope(self, id);
            }
            _ => {
                if let Some(v) = value.filter(|v| self.functions.contains_key(self.text(*v))) {
                    self.function_names
                        .insert(name.clone(), self.text(v).to_owned());
                }
                scope(self, usize::MAX);
            }
        }
    }

    /// Runs a function of the same file on the pointers it is given.
    fn follow(
        &mut self,
        call: Node<'_>,
        function: Node<'_>,
        args: &[Node<'_>],
        state: &mut State,
    ) -> bool {
        let mut d = function.child_by_field_name("declarator");
        while let Some(n) = d.filter(|n| n.kind() != "function_declarator") {
            d = n.child_by_field_name("declarator");
        }
        let (Some(list), Some(body)) = (
            d.and_then(|d| d.child_by_field_name("parameters")),
            function.child_by_field_name("body"),
        ) else {
            return false;
        };
        let params: Vec<Node<'_>> = list
            .named_children(&mut list.walk())
            .filter_map(|p| p.child_by_field_name("declarator"))
            .collect();
        if params.len() != args.len() || self.returns.len() >= MAX_CALLS {
            return false;
        }
        let given: Vec<(Option<usize>, Option<usize>)> = args
            .iter()
            .map(|a| {
                let plain = strip(*a);
                let address = (plain.kind() == "pointer_expression" && self.operator(plain) == "&")
                    .then(|| plain.child_by_field_name("argument"))
                    .flatten()
                    .and_then(|n| self.pointer(n));
                let own = self.pointer(plain);
                (
                    own,
                    address.or(own.and_then(|id| self.points_to.get(&id).copied())),
                )
            })
            .collect();
        for (arg, given) in args.iter().zip(&given) {
            if *given == (None, None) {
                self.argument(*arg, state);
            }
        }
        let scopes = std::mem::replace(&mut self.scopes, vec![HashMap::new()]);
        let mut by_value = Vec::new();
        for (param, (own, target)) in params.iter().zip(given) {
            let Some(name) = extract_c_declarator_ident(*param, self.source.as_bytes()) else {
                continue;
            };
            let id = self.count;
            self.count += 1;
            let is_reference = param.kind() == "reference_declarator"
                || param
                    .child_by_field_name("declarator")
                    .is_some_and(|d| d.kind() == "reference_declarator")
                || self.text(*param).contains('&');
            let now = own.map_or(LIVE, |own| self.get(own, state));
            self.set(id, now, state);
            if let Some(target) = target {
                self.points_to.insert(id, target);
            }
            if let (true, Some(own)) = (is_reference, own) {
                self.scopes[0].insert(name, own);
                continue;
            }
            self.scopes[0].insert(name, id);
            by_value.extend(own.map(|own| (own, id, now)));
        }
        self.returns.push((None, 0));
        let outermost = self.called_at.is_none();
        self.called_at
            .get_or_insert(call.start_position().row as u64 + 1);
        let goes_on = self.stmt(body, state);
        if outermost {
            self.called_at = None;
        }
        let (mut after, result) = self.returns.pop().unwrap_or_default();
        self.results
            .insert(call.id(), if result == 0 { LIVE } else { result });
        if goes_on {
            join_into(&mut after, state);
        }
        self.ended = after.is_none();
        if let Some(after) = after {
            *state = after;
        }
        self.scopes = scopes;
        for (own, id, before) in by_value {
            let now = if self.assigned.contains(&id) || self.escaped.contains(&id) {
                ANY
            } else {
                self.get(id, state)
            };
            if now != before {
                self.set(own, now, state);
            }
        }
        true
    }

    /// Whether the function called, which is not in this file, reads through a pointer passed as `p`.
    /// It may instead free it, or take it by reference and set it.
    fn reads_argument(&self, callee: &str) -> bool {
        if READERS.contains(&callee.trim_start_matches("std::")) {
            return true;
        }
        let lower = callee.to_ascii_lowercase();
        let hands_back = [
            "free", "release", "destroy", "delete", "unref", "close", "null", "new", "alloc",
            "init", "create", "make", "set", "get", "open", "read", "clear", "clean", "dispose",
        ]
        .iter()
        .any(|t| lower.contains(t));
        // An upper-case name is a macro, which can set the pointer.
        let is_macro = callee == callee.to_ascii_uppercase();
        is_plain_ident(callee) && !is_macro && !hands_back
    }

    fn call(&mut self, node: Node<'_>, state: &mut State) {
        let callee = node
            .child_by_field_name("function")
            .map_or("", |f| self.text(f));
        let args: Vec<Node<'_>> = node
            .child_by_field_name("arguments")
            .map(|l| l.named_children(&mut l.walk()).collect())
            .unwrap_or_default();
        if matches!(callee, "free" | "std::free" | "::free" | "g_free" | "kfree") {
            if let [only] = args[..] {
                self.released(only, state);
                return;
            }
        }
        if let Some(f) = node.child_by_field_name("function") {
            self.expr(f, state);
        }
        // Printing the address reads nothing behind it.
        if args
            .iter()
            .any(|a| a.kind() == "string_literal" && self.text(*a).contains("%p"))
        {
            return;
        }
        let named = self.function_names.get(callee).map(String::as_str);
        if let Some(function) = self.functions.get(named.unwrap_or(callee)).copied() {
            if self.follow(node, function, &args, state) {
                return;
            }
            for arg in args {
                match self.pointer(arg) {
                    Some(id) => self.set(id, ANY, state),
                    None => self.argument(arg, state),
                }
            }
            return;
        }
        for arg in args {
            let plain = strip(arg);
            if let Some(id) = self.pointer(plain) {
                if let Some(target) = self.points_to.get(&id) {
                    self.escaped.insert(*target);
                }
                if self.reads_argument(callee) {
                    self.used(plain, state);
                } else {
                    self.set(id, ANY, state);
                }
            } else {
                self.argument(arg, state);
            }
        }
    }

    /// An argument that is not a pointer by itself. `&p[0]` hands over what `p` points to.
    fn argument(&mut self, arg: Node<'_>, state: &mut State) {
        let plain = strip(arg);
        let element = (plain.kind() == "pointer_expression" && self.operator(plain) == "&")
            .then(|| plain.child_by_field_name("argument"))
            .flatten()
            .filter(|n| n.kind() == "subscript_expression")
            .and_then(|n| n.child_by_field_name("argument"));
        match element {
            Some(base) => self.used(base, state),
            None => self.expr(arg, state),
        }
    }

    /// A condition whose value cannot change between two places: no calls, no assignments.
    fn is_plain_condition(&self, cond: Node<'_>) -> bool {
        let mut stack = vec![cond];
        while let Some(n) = stack.pop() {
            if matches!(
                n.kind(),
                "call_expression" | "assignment_expression" | "update_expression" | "declaration"
            ) {
                return false;
            }
            stack.extend(n.named_children(&mut n.walk()));
        }
        true
    }

    /// Whether `between` may give a name of `cond` another value.
    fn changes_condition(&self, cond: &str, between: &str) -> bool {
        cond.split(|c: char| !(c.is_alphanumeric() || c == '_'))
            .filter(|w| w.starts_with(|c: char| c.is_alphabetic() || c == '_'))
            .any(|word| {
                between.match_indices(word).any(|(i, _)| {
                    let before = between[..i].trim_end();
                    let after = between[i + word.len()..].trim_start();
                    let writes = after.starts_with('=') && !after.starts_with("==")
                        || ["++", "--", "+=", "-=", "|=", "&=", "^="]
                            .iter()
                            .any(|op| after.starts_with(op));
                    writes || before.ends_with(['&', '+', '-']) && !before.ends_with("&&")
                })
            })
    }

    /// The states a condition asked before left behind, when nothing changed since.
    fn asked_before(&self, node: Node<'_>, cond: Node<'_>, state: &State) -> Option<Checked> {
        let text = self.text(cond);
        let seen = self.checked.get(text)?;
        let same = seen.block == node.parent()?.id()
            && seen.end <= node.start_byte()
            && !self.changes_condition(text, &self.source[seen.end..node.start_byte()]);
        if !same {
            return None;
        }
        let since = |branch: &State| -> State {
            (0..state.len())
                .map(|id| {
                    let kept = self.versions.get(id) == seen.versions.get(id)
                        && state.get(id) == seen.after.get(id);
                    if kept { branch.get(id) } else { state.get(id) }
                        .copied()
                        .unwrap_or(ANY)
                })
                .collect()
        };
        Some(Checked {
            then: seen.then.as_ref().map(since),
            other: seen.other.as_ref().map(since),
            ..seen.clone()
        })
    }

    fn expr(&mut self, node: Node<'_>, state: &mut State) {
        self.steps += 1;
        if self.steps >= MAX_STEPS {
            return;
        }
        let field = |f: &str| node.child_by_field_name(f);
        match node.kind() {
            "call_expression" => self.call(node, state),
            "delete_expression" => {
                let last = node.named_child_count().saturating_sub(1) as u32;
                if let Some(target) = node.named_child(last) {
                    self.released(target, state);
                }
            }
            "sizeof_expression" | "alignof_expression" | "decltype" => {}
            // `if (Item *p = find())`
            "declaration" => {
                self.stmt(node, state);
            }
            "lambda_expression" => {
                let mut stack = vec![node];
                while let Some(n) = stack.pop() {
                    if n.kind() == "identifier" {
                        if let Some(id) = self.pointer(n) {
                            self.escaped.insert(id);
                        }
                    }
                    stack.extend(n.named_children(&mut n.walk()));
                }
            }
            "assignment_expression" => {
                let (Some(left), Some(right)) = (field("left"), field("right")) else {
                    return;
                };
                self.expr(right, state);
                match self.pointer(left) {
                    Some(id) if self.operator(node) == "=" => {
                        let value = self.value_of(right, state);
                        self.set(id, value, state);
                        self.assigned.insert(id);
                        self.points_to.remove(&id);
                    }
                    Some(_) => {}
                    None => self.expr(left, state),
                }
            }
            "pointer_expression" => {
                let Some(inner) = field("argument") else {
                    return;
                };
                if self.operator(node) == "&" {
                    match self.pointer(inner) {
                        Some(id) => {
                            self.escaped.insert(id);
                        }
                        // `&p->x` and `&p[i]` only compute an address.
                        None if matches!(
                            inner.kind(),
                            "field_expression" | "subscript_expression"
                        ) => {}
                        None => self.expr(inner, state),
                    }
                } else {
                    self.used(inner, state);
                    self.expr(inner, state);
                }
            }
            "subscript_expression" => {
                if let Some(base) = field("argument") {
                    self.used(base, state);
                }
                self.children(node, state);
            }
            "field_expression" => {
                if let Some(base) = field("argument") {
                    if self.operator(node) == "->" {
                        self.used(base, state);
                    }
                    self.expr(base, state);
                }
            }
            "conditional_expression" => {
                let Some(cond) = field("condition") else {
                    return;
                };
                self.expr(cond, state);
                let mut other = state.clone();
                self.refine(cond, true, state);
                self.refine(cond, false, &mut other);
                if let Some(n) = field("consequence") {
                    self.expr(n, state);
                }
                if let Some(n) = field("alternative") {
                    self.expr(n, &mut other);
                }
                *state = join(state, &other);
            }
            "binary_expression" if matches!(self.operator(node), "&&" | "||") => {
                let (Some(left), Some(right)) = (field("left"), field("right")) else {
                    return;
                };
                self.expr(left, state);
                let mut rest = state.clone();
                self.refine(left, self.operator(node) == "&&", &mut rest);
                self.expr(right, &mut rest);
                *state = join(state, &rest);
            }
            _ => self.children(node, state),
        }
    }

    fn children(&mut self, node: Node<'_>, state: &mut State) {
        for ch in node.named_children(&mut node.walk()) {
            self.expr(ch, state);
        }
    }

    /// What `cond` being `holds` says about null pointers.
    fn refine(&self, cond: Node<'_>, holds: bool, state: &mut State) {
        let cond = strip(cond);
        let cond = if cond.kind() == "condition_clause" {
            match cond
                .child_by_field_name("value")
                .or_else(|| cond.named_child(0))
            {
                Some(n) => strip(n),
                None => return,
            }
        } else {
            cond
        };
        let field = |f: &str| cond.child_by_field_name(f);
        let (pointer, is_set) = match cond.kind() {
            "unary_expression" if self.operator(cond) == "!" => {
                if let Some(inner) = field("argument") {
                    self.refine(inner, !holds, state);
                }
                return;
            }
            "binary_expression" => {
                let (Some(left), Some(right)) = (field("left"), field("right")) else {
                    return;
                };
                let op = self.operator(cond);
                if (op == "&&" && holds) || (op == "||" && !holds) {
                    self.refine(left, holds, state);
                    self.refine(right, holds, state);
                    return;
                }
                let null = |n: Node<'_>| matches!(self.text(strip(n)), "NULL" | "nullptr" | "0");
                let pointer = if null(right) {
                    left
                } else if null(left) {
                    right
                } else {
                    return;
                };
                match op {
                    "==" => (self.pointer(pointer), !holds),
                    "!=" => (self.pointer(pointer), holds),
                    _ => return,
                }
            }
            _ => (self.pointer(cond), holds),
        };
        if let Some(id) = pointer {
            let now = self.get(id, state);
            let then = if is_set { now & !NULL } else { NULL };
            if let Some(slot) = state.get_mut(id) {
                *slot = if then == 0 { LIVE } else { then };
            }
        }
    }

    /// Runs a statement; false when nothing after it runs.
    fn stmt(&mut self, node: Node<'_>, state: &mut State) -> bool {
        self.steps += 1;
        if self.steps >= MAX_STEPS {
            return false;
        }
        let field = |f: &str| node.child_by_field_name(f);
        match node.kind() {
            "compound_statement" => {
                self.scopes.push(HashMap::new());
                let goes_on = self.block(node, state);
                self.scopes.pop();
                goes_on
            }
            "declaration" => {
                for d in node.children_by_field_name("declarator", &mut node.walk()) {
                    if d.kind() == "init_declarator" {
                        let value = d.child_by_field_name("value");
                        let address = value.map(strip).is_some_and(|v| {
                            v.kind() == "pointer_expression" && self.operator(v) == "&"
                        });
                        if let Some(v) = value.filter(|_| !address) {
                            self.expr(v, state);
                        }
                        if let Some(target) = d.child_by_field_name("declarator") {
                            let followed = value
                                .map(strip)
                                .and_then(|v| v.child_by_field_name("argument"))
                                .is_some_and(|v| {
                                    self.pointer(v).is_some()
                                        && target.kind() == "pointer_declarator"
                                });
                            if let Some(v) = value.filter(|_| address && !followed) {
                                self.expr(v, state);
                            }
                            self.declare(target, value, state);
                        }
                    } else {
                        self.declare(d, None, state);
                    }
                }
                true
            }
            "expression_statement" => {
                let Some(expr) = node.named_child(0) else {
                    return true;
                };
                self.ended = false;
                self.expr(expr, state);
                let ends = expr.kind() == "call_expression"
                    && (self.ended
                        || self.is_declared_noreturn(expr)
                        || matches!(
                            expr.child_by_field_name("function")
                                .map_or("", |f| self.text(f)),
                            "exit"
                                | "_exit"
                                | "_Exit"
                                | "abort"
                                | "longjmp"
                                | "std::exit"
                                | "std::abort"
                        ));
                !ends && expr.kind() != "throw_expression"
            }
            "return_statement" | "throw_statement" => {
                if let Some(value) = node.named_child(0) {
                    if self.pointer(value).is_some() && node.kind() == "return_statement" {
                        if self.returns.is_empty() && !self.is_static {
                            self.used(value, state);
                        }
                    } else {
                        self.expr(value, state);
                    }
                }
                if node.kind() == "return_statement" {
                    let result = node.named_child(0).map_or(0, |v| self.value_of(v, state));
                    if let Some((slot, results)) = self.returns.last_mut() {
                        join_into(slot, state);
                        *results |= result;
                    }
                }
                false
            }
            "goto_statement" => false,
            "break_statement" | "continue_statement" => {
                let at_break = node.kind() == "break_statement";
                // `continue` inside a `switch` belongs to the loop around it.
                if let Some((brk, cont)) = self.exits.last_mut() {
                    join_into(if at_break { brk } else { cont }, state);
                }
                false
            }
            "if_statement" => {
                let Some(cond) = field("condition") else {
                    return true;
                };
                self.scopes.push(HashMap::new());
                self.expr(cond, state);
                let plain = self.is_plain_condition(cond);
                let mut other = state.clone();
                if let Some(seen) = plain
                    .then(|| self.asked_before(node, cond, state))
                    .flatten()
                {
                    other = seen.other.unwrap_or(other);
                    *state = seen.then.unwrap_or_else(|| state.clone());
                }
                self.refine(cond, true, state);
                self.refine(cond, false, &mut other);
                let then = field("consequence").is_none_or(|n| self.stmt(n, state));
                let or = field("alternative").is_none_or(|n| self.stmt(n, &mut other));
                self.scopes.pop();
                if let (true, Some(block)) = (plain, node.parent()) {
                    let after = match (then, or) {
                        (true, true) => join(state, &other),
                        (true, false) => state.clone(),
                        _ => other.clone(),
                    };
                    let seen = Checked {
                        block: block.id(),
                        end: node.end_byte(),
                        versions: self.versions.clone(),
                        after,
                        then: then.then(|| state.clone()),
                        other: or.then(|| other.clone()),
                    };
                    self.checked.insert(self.text(cond), seen);
                }
                match (then, or) {
                    (true, true) => *state = join(state, &other),
                    (false, true) => *state = other,
                    _ => {}
                }
                then || or
            }
            "else_clause" => node.named_child(0).is_none_or(|n| self.stmt(n, state)),
            "while_statement" | "do_statement" | "for_statement" | "for_range_loop" => {
                self.repeat(node, state)
            }
            "switch_statement" => {
                if let Some(cond) = field("condition") {
                    self.expr(cond, state);
                }
                self.exits.push((None, None));
                let before = state.clone();
                let mut falls: Option<State> = None;
                let mut default = false;
                if let Some(body) = field("body") {
                    self.scopes.push(HashMap::new());
                    for arm in c_stmts::switch_arms(body) {
                        let label = arm.child_by_field_name("value").map(|n| n.id());
                        default |= label.is_none();
                        let mut own = falls
                            .take()
                            .map_or_else(|| before.clone(), |f| join(&f, &before));
                        let mut goes_on = true;
                        for ch in arm.named_children(&mut arm.walk()) {
                            if goes_on && Some(ch.id()) != label {
                                goes_on = self.stmt(ch, &mut own);
                            }
                        }
                        if goes_on {
                            falls = Some(own);
                        }
                    }
                    self.scopes.pop();
                }
                let (mut after, cont) = self.exits.pop().unwrap_or_default();
                if let (Some(c), Some((_, outer))) = (cont, self.exits.last_mut()) {
                    join_into(outer, &c);
                }
                if let Some(f) = falls {
                    join_into(&mut after, &f);
                }
                if !default {
                    join_into(&mut after, &before);
                }
                self.resume(after, state)
            }
            "labeled_statement" => {
                state.fill(ANY);
                let last = node.named_child_count().saturating_sub(1) as u32;
                node.named_child(last).is_none_or(|n| self.stmt(n, state))
            }
            "try_statement" => {
                let mut after = None;
                if field("body").is_none_or(|n| self.stmt(n, state)) {
                    join_into(&mut after, state);
                }
                for ch in node.named_children(&mut node.walk()) {
                    if ch.kind() == "catch_clause" {
                        let mut own = vec![ANY; self.count];
                        if ch
                            .child_by_field_name("body")
                            .is_none_or(|n| self.stmt(n, &mut own))
                        {
                            join_into(&mut after, &own);
                        }
                    }
                }
                self.resume(after, state)
            }
            // Either side may be the one that is compiled.
            "preproc_if" | "preproc_ifdef" | "preproc_else" | "preproc_elif" => {
                let skip = ["name", "condition", "alternative"]
                    .map(|f| field(f).map_or(usize::MAX, |n| n.id()));
                let mut other = state.clone();
                let mut own = true;
                for ch in node.named_children(&mut node.walk()) {
                    if own && !skip.contains(&ch.id()) {
                        own = self.stmt(ch, state);
                    }
                }
                let rest = field("alternative").is_none_or(|n| self.stmt(n, &mut other));
                match (own, rest) {
                    (true, true) => *state = join(state, &other),
                    (false, true) => *state = other,
                    _ => {}
                }
                own || rest
            }
            "comment" | "function_definition" | "type_definition" => true,
            _ => {
                self.expr(node, state);
                true
            }
        }
    }

    fn resume(&self, after: Option<State>, state: &mut State) -> bool {
        match after {
            Some(s) => {
                *state = s;
                true
            }
            None => false,
        }
    }

    fn block(&mut self, node: Node<'_>, state: &mut State) -> bool {
        let mut goes_on = true;
        let mut jumped: Option<&str> = None;
        for ch in node.named_children(&mut node.walk()) {
            if ch.kind() == "comment" {
                continue;
            }
            let label = (ch.kind() == "labeled_statement")
                .then(|| ch.child_by_field_name("label").map_or("", |n| self.text(n)));
            if !goes_on && label.is_none() {
                jumped = None;
                continue;
            }
            // `goto next; next: ..` with nobody else jumping there.
            let only_way = label.is_some_and(|l| {
                jumped == Some(l)
                    && self.source.matches(&format!("goto {l};")).count() <= self.labels(l)
            });
            goes_on = if only_way {
                let last = ch.named_child_count().saturating_sub(1) as u32;
                ch.named_child(last).is_none_or(|n| self.stmt(n, state))
            } else {
                self.stmt(ch, state)
            };
            jumped = (ch.kind() == "goto_statement")
                .then(|| ch.child_by_field_name("label").map_or("", |n| self.text(n)));
        }
        goes_on
    }

    /// How many functions of the file have a label of this name.
    fn labels(&self, label: &str) -> usize {
        self.source
            .lines()
            .filter(|l| l.trim_start().starts_with(&format!("{label}:")))
            .count()
    }

    /// `[[noreturn]] void stop();`, `_Noreturn void stop(void);`
    fn is_declared_noreturn(&self, call: Node<'_>) -> bool {
        let name = call
            .child_by_field_name("function")
            .map_or("", |f| self.text(f));
        self.source.match_indices("oreturn").any(|(i, _)| {
            self.source[i..]
                .split(['(', ';', '{'])
                .next()
                .and_then(|head| head.split_whitespace().last())
                .is_some_and(|last| last.trim_start_matches('*') == name)
        })
    }

    /// `for (i = 0; i < 3; i++)`
    fn runs_at_least_once(&self, node: Node<'_>) -> bool {
        let field = |f: &str| node.child_by_field_name(f);
        let (Some(init), Some(cond)) = (field("initializer"), field("condition")) else {
            return false;
        };
        let (Some(left), Some(right)) = (
            cond.child_by_field_name("left"),
            cond.child_by_field_name("right"),
        ) else {
            return false;
        };
        let start = self
            .text(init)
            .trim_end_matches(';')
            .split_once('=')
            .filter(|(name, _)| name.split_whitespace().last() == Some(self.text(left)))
            .and_then(|(_, v)| parse_java_int(v.trim()));
        match (start, parse_java_int(self.text(right))) {
            (Some(a), Some(b)) => match self.operator(cond) {
                "<" => a < b,
                "<=" => a <= b,
                _ => false,
            },
            _ => false,
        }
    }

    fn repeat(&mut self, node: Node<'_>, state: &mut State) -> bool {
        let field = |f: &str| node.child_by_field_name(f);
        self.scopes.push(HashMap::new());
        if let Some(init) = field("initializer") {
            if init.kind() == "declaration" {
                self.stmt(init, state);
            } else {
                self.expr(init, state);
            }
        }
        if let Some(range) = field("right") {
            self.expr(range, state);
        }
        let cond = field("condition");
        let cond_text = cond.map_or("1", |c| self.text(c).trim_matches(['(', ')', ' ']));
        let endless = node.kind() != "for_range_loop" && matches!(cond_text, "1" | "true" | "TRUE");
        let once = node.kind() == "do_statement" && matches!(cond_text, "0" | "false" | "FALSE");
        let tests_first = node.kind() != "do_statement";
        let runs = self.runs_at_least_once(node);
        let mut after: Option<State> = None;
        let passes = if once { 1 } else { 2 };
        let mut entry = state.clone();
        for pass in 1..=passes {
            let last = pass == passes;
            self.quiet += u32::from(!last);
            self.exits.push((None, None));
            let mut own = entry.clone();
            if let (true, Some(c)) = (tests_first, cond) {
                self.expr(c, &mut own);
                if !endless && last && !runs {
                    let mut left = own.clone();
                    self.refine(c, false, &mut left);
                    join_into(&mut after, &left);
                }
                self.refine(c, true, &mut own);
            } else if tests_first && !endless && last {
                join_into(&mut after, &own);
            }
            // `for (Item *p : items)`: another one each time.
            if let Some(item) = field("declarator").filter(|_| node.kind() == "for_range_loop") {
                self.declare(item, None, &mut own);
            }
            let ran = field("body").is_none_or(|b| self.stmt(b, &mut own));
            let (brk, cont) = self.exits.pop().unwrap_or_default();
            let mut end = ran.then_some(own);
            if let Some(c) = cont {
                join_into(&mut end, &c);
            }
            if let Some(end) = end.as_mut() {
                if let Some(update) = field("update") {
                    self.expr(update, end);
                }
                if let (false, Some(c)) = (tests_first, cond) {
                    self.expr(c, end);
                }
            }
            self.quiet -= u32::from(!last);
            if last {
                if let Some(b) = brk {
                    join_into(&mut after, &b);
                }
                if let Some(end) = end.filter(|_| !endless) {
                    join_into(&mut after, &end);
                }
            } else if let Some(end) = end {
                entry = join(&entry, &end);
            }
        }
        self.scopes.pop();
        self.resume(after, state)
    }
}
