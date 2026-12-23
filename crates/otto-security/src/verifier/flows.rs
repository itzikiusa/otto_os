//! Input that crosses functions of one file: which parameters receive it from a call, and which
//! functions return it. The file is evaluated again until nothing new is found.

use super::eval::{AbstractValue, Env};
use super::polyglot::{is_function_node, PolyEvaluator, PolyLang};
use super::polyglot_detectors::is_plain_ident;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use tree_sitter::Node;

/// Runs over one file; each can only add facts.
pub(super) const MAX_ROUNDS: u8 = 4;
/// Files with more functions are evaluated without the extra callers and helpers.
const MAX_LINKED_FNS: usize = 200;

#[derive(Debug, Default, Clone)]
pub(super) struct Flows {
    /// Functions by name with how often the file defines that name.
    pub(super) definitions: HashMap<String, u32>,
    /// Bit `i` is set when some call passes input as argument `i`.
    params: RefCell<HashMap<String, u32>>,
    returns_input: RefCell<HashSet<String>>,
    /// Go functions tried with input in every parameter, and whether they returned it.
    passes_input: RefCell<HashMap<String, bool>>,
    /// JavaScript functions that some call passes input to: what they returned for it.
    answers: RefCell<HashMap<String, Answer>>,
    round: Cell<u32>,
    changed: Cell<bool>,
}

/// What a function returned in one round.
#[derive(Debug, Clone)]
struct Answer {
    round: u32,
    value: AbstractValue,
    /// It handed out input as it came, in this round or before.
    open: bool,
}

impl Flows {
    /// Whether the round that just ended found something new. The next one starts here.
    pub(super) fn take_changed(&self) -> bool {
        self.round.set(self.round.get() + 1);
        self.changed.replace(false)
    }

    fn add_param(&self, name: &str, index: usize) {
        let mut params = self.params.borrow_mut();
        let bits = params.entry(name.to_owned()).or_insert(0);
        let bit = 1u32 << index.min(31);
        if *bits & bit == 0 {
            *bits |= bit;
            self.changed.set(true);
        }
    }

    fn add_return(&self, name: &str) {
        if self.returns_input.borrow_mut().insert(name.to_owned()) {
            self.changed.set(true);
        }
    }

    /// One value that `name` returned. The first one of a round replaces what an earlier round,
    /// which knew less, made of the function.
    fn add_answer(&self, name: &str, value: &AbstractValue) {
        let round = self.round.get();
        let mut answers = self.answers.borrow_mut();
        let before = answers.get(name);
        let was_open = before.is_some_and(|answer| answer.open);
        let next = match before {
            Some(answer) if answer.round == round => answer.value.join(value),
            _ => value.clone(),
        };
        let open = was_open || next.is_unprotected();
        // Callers that were evaluated before this have to look again.
        if before.is_none() || open != was_open {
            self.changed.set(true);
        }
        let answer = Answer {
            round,
            value: next,
            open,
        };
        answers.insert(name.to_owned(), answer);
    }
}

/// The name a function is called by: its own, or the variable it is assigned to.
pub(super) fn local_name<'s>(node: Node<'_>, source: &'s str) -> Option<&'s str> {
    let name = node.child_by_field_name("name").or_else(|| {
        node.parent()
            .filter(|p| p.kind() == "variable_declarator")?
            .child_by_field_name("name")
    })?;
    source.get(name.byte_range()).filter(|n| is_plain_ident(n))
}

/// The key of a function in `Flows`: a Go method is `Type.name`, because other types and the
/// package itself can use the same name.
pub(super) fn flow_key(lang: PolyLang, node: Node<'_>, source: &str) -> Option<String> {
    let name = local_name(node, source)?;
    if lang != PolyLang::Go {
        return Some(name.to_owned());
    }
    if node.kind() == "method_declaration" {
        let receiver = node.child_by_field_name("receiver")?.named_child(0)?;
        let ty = source.get(receiver.child_by_field_name("type")?.byte_range())?;
        return Some(format!("{}.{name}", type_name(ty)));
    }
    Some(name.to_owned())
}

/// `*Server[T]` is `Server`.
pub(super) fn type_name(ty: &str) -> &str {
    let ty = ty.trim().trim_start_matches('*');
    ty.split('[').next().unwrap_or(ty).trim()
}

/// Function start lines worth evaluating besides those with a sink inside: their callers, which
/// may pass input in, and the helpers they call, which may return it.
pub(super) fn linked_functions(root: Node<'_>, source: &str, sink_lines: &[u64]) -> HashSet<u64> {
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if is_function_node(node.kind()) {
            let start = node.start_position().row as u64 + 1;
            let end = node.end_position().row as u64 + 1;
            let at = sink_lines.partition_point(|l| *l < start);
            let has_sink = sink_lines.get(at).is_some_and(|l| *l <= end);
            let text = source.get(node.byte_range()).unwrap_or("");
            found.push((start, has_sink, local_name(node, source), text));
            if found.len() > MAX_LINKED_FNS {
                return HashSet::new();
            }
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    let calls = |text: &str, name: Option<&str>| {
        name.is_some_and(|name| {
            text.match_indices(name)
                .any(|(at, _)| text[at + name.len()..].starts_with('('))
        })
    };
    found
        .iter()
        .filter(|(_, has_sink, name, text)| {
            !has_sink
                && found.iter().any(|(_, other_sink, other_name, other_text)| {
                    *other_sink && (calls(text, *other_name) || calls(other_text, *name))
                })
        })
        .map(|(start, ..)| *start)
        .collect()
}

/// A number or a bool holds no text an attacker could shape.
fn is_scalar(lang: PolyLang, ty: &str) -> bool {
    let ty = ty.trim_start_matches(':').trim();
    match lang {
        PolyLang::Go => super::frameworks::go::is_go_scalar_type(ty),
        _ => matches!(ty, "number" | "boolean" | "bigint"),
    }
}

impl<'a> PolyEvaluator<'a> {
    /// The one function of this file that `callee` can mean.
    pub(super) fn local_callee(&self, callee: &str, method: &str) -> Option<String> {
        let callee = callee.trim();
        let own = callee == method
            || matches!(
                callee.strip_suffix(method),
                Some("this." | "self." | "Self::")
            );
        // A Go method through its receiver: `s.run(x)`.
        let through = callee
            .strip_suffix(method)
            .and_then(|r| r.strip_suffix('.'))
            .and_then(|r| {
                let (name, ty) = self.receiver.as_ref()?;
                (name == r).then(|| format!("{ty}.{method}"))
            });
        let key = through.or_else(|| own.then(|| method.to_owned()))?;
        (self.file_ctx.flows.definitions.get(&key) == Some(&1)).then_some(key)
    }

    /// Notes input passed to a function of this file. `Some` when that function returns input
    /// whatever it is called with.
    pub(super) fn follow_local_call(
        &mut self,
        callee: &str,
        method: &str,
        args: &[AbstractValue],
        raw: &[&str],
    ) -> Option<AbstractValue> {
        // In Go and Rust this found nothing real in open-source services, only checked values.
        if matches!(self.lang, PolyLang::Go | PolyLang::Rust) {
            return None;
        }
        let name = self.local_callee(callee, method)?;
        for (index, (value, raw)) in args.iter().zip(raw).enumerate() {
            if raw.starts_with("...") || raw.ends_with("...") {
                break;
            }
            if value.is_unprotected() {
                self.file_ctx.flows.add_param(&name, index);
            }
        }
        let flows = &self.file_ctx.flows;
        if flows.returns_input.borrow().contains(&name) {
            return Some(AbstractValue::Tainted);
        }
        // `const load = (id) => store.find(id)` answers what the store does.
        let given = args.iter().any(AbstractValue::is_unprotected);
        if !given || !self.is_js() || self.file_ctx.escapers.contains_key(&name) {
            return None;
        }
        let answers = flows.answers.borrow();
        let answer = &answers.get(&name)?.value;
        (answer.is_any_tainted() && !answer.is_unprotected()).then(|| answer.clone())
    }

    /// True for a Go function of this file whose result holds nothing of its arguments, such as the
    /// name of the temporary file it filled.
    pub(super) fn drops_input(&self, callee: &str, method: &str, call: Node<'a>) -> bool {
        if self.lang != PolyLang::Go {
            return false;
        }
        let Some(name) = self.local_callee(callee, method) else {
            return false;
        };
        let flows = &self.file_ctx.flows;
        if let Some(passes) = flows.passes_input.borrow().get(&name) {
            return !passes;
        }
        // Also the answer for a function that calls itself.
        flows.passes_input.borrow_mut().insert(name.clone(), true);
        let mut root = call;
        while let Some(parent) = root.parent() {
            root = parent;
        }
        let function = root
            .named_children(&mut root.walk())
            .find(|n| flow_key(self.lang, *n, self.source).as_deref() == Some(name.as_str()));
        let Some(function) = function else {
            return false;
        };
        let text = self.text(function);
        // Values collected in a buffer and named results are not followed.
        let collects = [
            "Buffer",
            "Builder",
            ".Write",
            "Fprint",
            "Decode",
            "Unmarshal",
        ]
        .iter()
        .any(|word| text.contains(word));
        let named = function
            .child_by_field_name("result")
            .is_some_and(|result| {
                result
                    .named_children(&mut result.walk())
                    .any(|n| n.child_by_field_name("name").is_some())
            });
        if collects || named {
            return false;
        }
        flows.passes_input.borrow_mut().insert(name.clone(), false);
        let mut probe = PolyEvaluator::new(self.lang, self.source, 0, self.file_ctx);
        probe.probing = true;
        if probe.analyze_fn(function).incomplete {
            flows.passes_input.borrow_mut().insert(name.clone(), true);
        }
        !flows.passes_input.borrow()[&name]
    }

    /// Marks the parameters that some call in this file fills with input.
    pub(super) fn seed_flows(&mut self, node: Node<'a>, env: &mut Env) {
        self.receiver = node
            .child_by_field_name("receiver")
            .and_then(|r| r.named_child(0))
            .and_then(|r| {
                let name = self.text(r.child_by_field_name("name")?).to_owned();
                let ty = type_name(self.text(r.child_by_field_name("type")?)).to_owned();
                Some((name, ty))
            });
        if let Some(inputs) = self.file_ctx.go.as_ref().and_then(|home| home.inputs()) {
            env.vars.extend(inputs.iter().cloned());
            return;
        }
        self.flow_name = flow_key(self.lang, node, self.source)
            .filter(|name| self.file_ctx.flows.definitions.get(name) == Some(&1));
        let Some(name) = &self.flow_name else {
            return;
        };
        let known = self.file_ctx.flows.params.borrow().get(name).copied();
        let bits = if self.probing {
            u32::MAX
        } else {
            known.unwrap_or(0)
        };
        if bits == 0 {
            return;
        }
        // What it returns now depends on the caller.
        if !self.probing {
            let name = self.flow_name.take();
            self.answering = name.filter(|_| self.is_js());
        }
        let mut names = Vec::new();
        if let Some(only) = node.child_by_field_name("parameter") {
            names.push(Some(self.text(only)));
        } else if let Some(list) = node.child_by_field_name("parameters") {
            for param in list.named_children(&mut list.walk()) {
                if matches!(param.kind(), "comment" | "self_parameter") {
                    continue;
                }
                let scalar = param
                    .child_by_field_name("type")
                    .is_some_and(|ty| is_scalar(self.lang, self.text(ty)));
                let mut cursor = param.walk();
                let mut named: Vec<Node<'a>> =
                    param.children_by_field_name("name", &mut cursor).collect();
                if named.is_empty() {
                    named.extend(
                        param
                            .child_by_field_name("pattern")
                            .or_else(|| param.child_by_field_name("left")),
                    );
                }
                if named.is_empty() {
                    named.push(param);
                }
                names.extend(named.iter().map(|n| (!scalar).then_some(self.text(*n))));
            }
        }
        for (index, name) in names.into_iter().enumerate() {
            let Some(name) = name.filter(|n| is_plain_ident(n)) else {
                continue;
            };
            if bits & (1 << index.min(31)) != 0 {
                env.vars.insert(name.to_owned(), AbstractValue::Tainted);
            }
        }
    }

    /// `return value` of the function being evaluated, not of a closure in it.
    pub(super) fn note_return(&self, value: &AbstractValue) {
        if let (Some(name), 0) = (self.answering.as_deref(), self.closure_depth) {
            self.file_ctx.flows.add_answer(name, value);
        }
        if let Some(name) = self.flow_name.as_deref() {
            if self.closure_depth != 0 || !value.is_any_tainted() {
                return;
            }
            let flows = &self.file_ctx.flows;
            if self.probing {
                flows
                    .passes_input
                    .borrow_mut()
                    .insert(name.to_owned(), true);
            } else if value.is_unprotected() {
                flows.add_return(name);
            }
        }
    }
}
