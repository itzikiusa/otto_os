//! Calls of the project's own functions: what they return, and what their answer proves about the
//! arguments.

use super::super::eval::{carries_input, is_guess, AbstractValue, Env, CWE_MASK_PATH, GUESSED};
use super::super::go_safety::words_of;
use super::super::polyglot::{PolyEvaluator, PolyLang};
use super::super::polyglot_detectors::is_plain_ident;
use super::super::url_safety::{FULLY_CHECKED, NO_PARENT_STEP, ONE_SEGMENT};
use super::{Answer, Decides};
use tree_sitter::Node;

/// What is known about the text itself, whatever it is used for.
const TEXT_MARKS: u32 = NO_PARENT_STEP | ONE_SEGMENT;

fn marks_of(value: &AbstractValue) -> u32 {
    match value {
        AbstractValue::Sanitized(mask) => mask & TEXT_MARKS,
        _ => 0,
    }
}

/// `strings.ToLower(name)`: cutting the ends or changing letters adds no `/` and no `..`.
fn keeps_marks(callee: &str) -> bool {
    matches!(
        callee,
        "strings.ToLower"
            | "strings.ToUpper"
            | "strings.TrimSpace"
            | "strings.Trim"
            | "strings.TrimLeft"
            | "strings.TrimRight"
            | "strings.TrimPrefix"
            | "strings.TrimSuffix"
            | "path.Clean"
            | "filepath.Clean"
            | "filepath.FromSlash"
            | "filepath.ToSlash"
    )
}

/// `cache.Get(key)`, `files.Load(id)`: the argument only finds something that was stored before.
/// Not `paths.GetPath(name)`, which may build its answer from the name.
fn looks_up(owner: &str, method: &str) -> bool {
    let words = words_of(method);
    let Some((verb, rest)) = words.split_first() else {
        return false;
    };
    let finds = [
        "get", "find", "load", "lookup", "fetch", "take", "first", "query", "select",
    ];
    let builds = [
        "path",
        "file",
        "filename",
        "dir",
        "directory",
        "folder",
        "url",
        "uri",
        "link",
        "name",
        "location",
        "address",
    ];
    // What holds the answer came with the request, or the argument is the text to read.
    let not_a_store = [
        "json", "xml", "yaml", "toml", "form", "values", "params", "query", "header", "headers",
        "req", "request", "ctx", "context", "claims", "args", "flags", "body", "parser", "decoder",
        "reader", "template", "client", "http",
    ];
    let has = |words: &[String], known: &[&str]| words.iter().any(|w| known.contains(&w.as_str()));
    let owner = words_of(owner.rsplit('.').next().unwrap_or(owner));
    let by_key = rest.iter().any(|word| word == "by");
    !owner.is_empty()
        && finds.contains(&verb.as_str())
        && (by_key || !has(rest, &builds))
        && !has(&owner, &not_a_store)
}

/// `uuid.Parse(id)` without an error: `id` holds only digits, letters and dashes.
fn parses_id(callee: &str) -> bool {
    matches!(
        callee,
        "uuid.Parse"
            | "uuid.FromString"
            | "strconv.Atoi"
            | "strconv.ParseInt"
            | "strconv.ParseUint"
            | "ulid.Parse"
            | "ulid.ParseStrict"
            | "xid.FromString"
    )
}

/// What `value` is safe for.
fn proven_mask(value: &AbstractValue) -> u32 {
    match value {
        AbstractValue::Sanitized(mask) | AbstractValue::SafeFor(mask) => *mask,
        value if value.is_always_safe() => FULLY_CHECKED | TEXT_MARKS,
        _ => 0,
    }
}

/// The arguments of the call that `code` goes on with, which must be closed.
fn call_args(code: &str) -> Option<Vec<&str>> {
    let mut depth = 0usize;
    let mut args = Vec::new();
    let mut start = 0;
    for (at, c) in code.char_indices() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' if depth == 0 => {
                args.push(code[start..at].trim());
                return Some(args);
            }
            ')' | ']' | '}' => depth = depth.checked_sub(1)?,
            ',' if depth == 0 => {
                args.push(code[start..at].trim());
                start = at + 1;
            }
            _ => {}
        }
    }
    None
}

/// Words of `code` that can be variables.
fn names_in(code: &str) -> impl Iterator<Item = &str> {
    code.split(|c: char| !(c.is_alphanumeric() || c == '_'))
        .filter(|word| !word.is_empty())
}

impl<'a> PolyEvaluator<'a> {
    /// What the project's own function `callee` does with arguments like `seeds`.
    fn go_answer(&self, callee: &str, seeds: Vec<Option<u32>>) -> Option<Answer> {
        let home = self.file_ctx.go.as_ref()?;
        let place = home.place(callee.trim(), |owner| match &self.receiver {
            Some((name, ty)) if name == owner => Some(ty.clone()),
            _ => self.var_types.get(owner).cloned(),
        })?;
        home.ask(&place, seeds)
    }

    /// The result of a Go call that was given input, when there is something to say about it.
    pub(in crate::verifier) fn follow_go_call(
        &mut self,
        call: Node<'a>,
        (callee, method): (&str, &str),
        receiver: &AbstractValue,
        args: &[AbstractValue],
    ) -> Option<AbstractValue> {
        if self.lang != PolyLang::Go {
            return None;
        }
        let owner = callee.rsplit_once('.').map_or("", |(owner, _)| owner);
        // A builder that a loop filled with single characters.
        if args.is_empty() && matches!(method, "String" | "Bytes") && receiver.is_any_tainted() {
            let is_filled = self.fn_text.contains(&format!("{owner}.Write"));
            return (is_filled && is_plain_ident(owner)).then(|| receiver.clone());
        }
        if carries_input(receiver) || !args.iter().any(carries_input) {
            return None;
        }
        let real = self.go_real_callee(callee);
        if real == "strings.Map" {
            return self.mapped_go_text(call, args.get(1)?);
        }
        if keeps_marks(&real) {
            let marks = marks_of(&args[0]);
            let guessed = if is_guess(&args[0]) { GUESSED } else { 0 };
            return (marks != 0).then_some(AbstractValue::Sanitized(marks | guessed));
        }
        let seeds = args.iter().map(|arg| match arg {
            AbstractValue::Tainted => Some(0),
            AbstractValue::Sanitized(mask) => Some(*mask),
            _ => None,
        });
        let is_own = self.local_callee(callee, method).is_some();
        let answer = self.go_answer(callee, seeds.collect());
        match answer.and_then(|answer| answer.value) {
            // See `drops_input`.
            Some(AbstractValue::Unknown) | None if is_own => None,
            Some(value) if carries_input(&value) => {
                let guessed = if is_own { 0 } else { GUESSED };
                let marks = marks_of(&value);
                (marks != 0).then_some(AbstractValue::Sanitized(marks | guessed))
            }
            Some(value) => Some(value),
            None if self.hands_on_text(callee) => None,
            None => self.go_unread_result((owner, method), args),
        }
    }

    /// The result of a function that can't be read.
    fn go_unread_result(
        &mut self,
        (owner, method): (&str, &str),
        args: &[AbstractValue],
    ) -> Option<AbstractValue> {
        // `gjson.Get(body, "path")` is a package, not a store.
        let root = owner.split('.').next().unwrap_or("");
        let is_package = self
            .file_ctx
            .go
            .as_ref()
            .is_some_and(|home| home.imports.contains_key(root));
        if !is_package && looks_up(owner, method) {
            return Some(AbstractValue::Unknown);
        }
        // Made from a plain name, it is no path that the request chose.
        let mut given = args.iter().filter(|arg| carries_input(arg));
        given.all(|arg| marks_of(arg) != 0).then(|| {
            self.analysis.incomplete = true;
            AbstractValue::Sanitized(GUESSED | CWE_MASK_PATH)
        })
    }

    /// `dir + "/" + filepath.Base(name)`: a file directly inside the folder.
    pub(in crate::verifier) fn go_file_in_folder(
        &self,
        left: Node<'a>,
        folder: &AbstractValue,
        name: &AbstractValue,
    ) -> bool {
        self.lang == PolyLang::Go
            && marks_of(name) & ONE_SEGMENT != 0
            && !folder.is_any_tainted()
            && self.text(left).ends_with("/\"")
    }

    /// `if !isHash(name) { return }`: what a check of this project proves about its arguments.
    pub(in crate::verifier) fn note_go_check(
        &self,
        callee: &str,
        args: &[Node<'a>],
        holds: bool,
        env: &mut Env,
    ) {
        let is_open = |arg: &Node<'a>| {
            let text = self.text(*arg);
            text.contains('.') || env.get_var(text).is_any_tainted()
        };
        if self.lang != PolyLang::Go || !args.iter().any(is_open) {
            return;
        }
        let Some(answer) = self.go_answer(callee, vec![Some(0); args.len()]) else {
            return;
        };
        for (arg, mask) in args.iter().zip(&answer.checks[usize::from(holds)]) {
            env.mark_passed_check(self.text(*arg), *mask);
        }
    }

    /// `if err := checkName(name); err != nil { return }`, or with the call on the line before.
    pub(in crate::verifier) fn note_go_no_error(&self, test: Node<'a>, holds: bool, env: &mut Env) {
        let part = |field| {
            let part: Option<Node<'a>> = test.child_by_field_name(field);
            part.map_or("", |n| self.text(n))
        };
        let (error, op) = (part("left"), part("operator"));
        let passed = (op == "!=" && !holds) || (op == "==" && holds);
        if self.lang != PolyLang::Go || !passed || part("right") != "nil" {
            return;
        }
        let mut branch = test;
        while branch.kind() != "if_statement" {
            match branch.parent() {
                Some(parent) if parent.kind() != "block" => branch = parent,
                _ => return,
            }
        }
        let made = [
            branch.child_by_field_name("initializer"),
            branch.prev_named_sibling(),
        ];
        let call = made.into_iter().flatten().find_map(|made| {
            let targets = self.text(made.child_by_field_name("left")?);
            let call = made.child_by_field_name("right")?.named_child(0)?;
            let sets = targets.split(',').any(|target| target.trim() == error);
            (sets && call.kind() == "call_expression").then_some(call)
        });
        if let Some(call) = call {
            self.note_go_succeeded(call, env);
        }
    }

    /// `call` returned no error.
    fn note_go_succeeded(&self, call: Node<'a>, env: &mut Env) {
        let callee = call
            .child_by_field_name("function")
            .map_or("", |n| self.text(n).trim());
        let Some(list) = call.child_by_field_name("arguments") else {
            return;
        };
        let mut cursor = list.walk();
        let args: Vec<Node<'a>> = list.named_children(&mut cursor).collect();
        if let Some(id) = args
            .first()
            .filter(|_| parses_id(&self.go_real_callee(callee)))
        {
            env.mark_passed_check(self.text(*id), FULLY_CHECKED | TEXT_MARKS);
        } else {
            self.note_go_check(callee, &args, true, env);
        }
    }

    /// `rel, err := filepath.Rel(base, path)`, and `rel` does not start with `..`: `path` is
    /// inside `base`.
    pub(in crate::verifier) fn note_go_relative(
        &self,
        callee: &str,
        args: &[Node<'a>],
        env: &mut Env,
    ) {
        let &[rel, start] = args else { return };
        if self.lang != PolyLang::Go || !matches!(callee, "strings.HasPrefix" | "strings.Contains")
        {
            return;
        }
        let start: String = self.text(start).split_whitespace().collect();
        let is_step = matches!(
            start.as_str(),
            r#""..""#
                | r#""../""#
                | r#"".."+string(filepath.Separator)"#
                | r#"".."+string(os.PathSeparator)"#
        );
        let rel = self.text(rel);
        if !is_step || !is_plain_ident(rel) {
            return;
        }
        let mut made = self.fn_text.lines().filter_map(|line| {
            let (left, call) = line.split_once("filepath.Rel(")?;
            let targets = left.trim_end().trim_end_matches([':', '=', ' ']);
            let first = targets.split(',').next()?;
            (names_in(first).last() == Some(rel)).then_some(call)
        });
        let (Some(call), None) = (made.next(), made.next()) else {
            return;
        };
        let Some(&[base, path]) = call_args(call).as_deref() else {
            return;
        };
        let is_made_here = base.contains('(') && !base.starts_with("filepath.");
        if is_made_here || names_in(base).any(|name| env.get_var(name).is_any_tainted()) {
            return;
        }
        for name in [rel, path] {
            env.mark_passed_check(name, CWE_MASK_PATH);
        }
    }

    /// Notes one `return` of a function that is read to learn what it does.
    pub(in crate::verifier) fn note_go_return(
        &mut self,
        node: Node<'a>,
        first: Option<&AbstractValue>,
        env: &Env,
    ) {
        let file_ctx = self.file_ctx;
        let probe = file_ctx.go.as_ref().and_then(|home| home.probe.as_ref());
        let Some(probe) = probe.filter(|_| self.closure_depth == 0) else {
            return;
        };
        let mut cursor = node.walk();
        let mut values: Vec<Node<'a>> = node.named_children(&mut cursor).collect();
        if let [list] = values.as_slice() {
            if list.kind() == "expression_list" {
                let list = *list;
                values = list.named_children(&mut list.walk()).collect();
            }
        }
        let named = probe.signature.result_name.as_deref();
        let name = values.first().map_or(named, |value| {
            Some(self.text(*value).trim_start_matches(['&', '*']))
        });
        let value = match first {
            _ if probe.signature.is_scalar => AbstractValue::Clean,
            Some(value) => value.clone(),
            None => name.map_or(AbstractValue::Unknown, |name| env.get_var(name)),
        };
        // `o.Path = path; return o`
        let holds_input = |name: &str| {
            env.vars.iter().any(|(var, part)| {
                carries_input(part)
                    && var
                        .strip_prefix(name)
                        .is_some_and(|rest| rest.starts_with(['.', '[']))
            })
        };
        let value = match name {
            Some(name) if !value.is_any_tainted() && holds_input(name) => AbstractValue::Tainted,
            _ => value,
        };
        let mut seen = probe.value.borrow_mut();
        *seen = Some(match seen.take() {
            Some(other) => other.join(&value),
            None => value,
        });
        drop(seen);
        if let Some(last) = values.last() {
            self.note_go_decision(*last, env);
        }
    }

    /// Notes what holds for the parameters where the function says yes or no.
    fn note_go_decision(&mut self, last: Node<'a>, env: &Env) {
        let file_ctx = self.file_ctx;
        let Some(probe) = file_ctx.go.as_ref().and_then(|home| home.probe.as_ref()) else {
            return;
        };
        let text = self.text(last);
        let note = |yes: bool, env: &Env| {
            let params = probe.signature.params.iter();
            let masks = params.map(|(name, _)| proven_mask(&env.get_var(name)));
            let mut checks = probe.checks.borrow_mut();
            match &mut checks[usize::from(yes)] {
                Some(known) => known.iter_mut().zip(masks).for_each(|(a, b)| *a &= b),
                none => *none = Some(masks.collect()),
            }
        };
        match (probe.signature.decides, text) {
            (Decides::Bool, "true") => note(true, env),
            (Decides::Bool, "false") => note(false, env),
            (Decides::Bool, _) => {
                for yes in [true, false] {
                    let mut own = env.clone();
                    self.apply_guard_refinements(last, yes, &mut own, 0);
                    note(yes, &own);
                }
            }
            (Decides::Error, "nil") => note(true, env),
            (Decides::Error, _) if self.is_go_failure(last) => {}
            (Decides::Error, _) => {
                let mut own = env.clone();
                if last.kind() == "call_expression" {
                    self.note_go_succeeded(last, &mut own);
                }
                note(true, &own);
            }
            (Decides::Nothing, _) => {}
        }
    }

    /// The returned `value` is certainly an error: a new one, or made from `err` below
    /// `if err != nil`.
    fn is_go_failure(&self, value: Node<'a>) -> bool {
        let text = self.text(value);
        let last = text.rsplit('.').next().unwrap_or(text);
        if text.starts_with("fmt.Errorf(")
            || text.starts_with("errors.New(")
            || (last.starts_with("Err") && is_plain_ident(last))
        {
            return true;
        }
        let mut inner = value;
        while let Some(outer) = inner.parent() {
            let is_consequence =
                outer.child_by_field_name("consequence").map(|n| n.id()) == Some(inner.id());
            if outer.kind() == "if_statement" && is_consequence {
                let test = outer
                    .child_by_field_name("condition")
                    .map_or("", |n| self.text(n));
                if names_in(text).any(|name| test == format!("{name} != nil")) {
                    return true;
                }
            }
            inner = outer;
        }
        false
    }
}
