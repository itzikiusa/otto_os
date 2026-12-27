//! AST, container, and pure-call helpers for the Python Stage-2 verifier.

use std::collections::HashMap;

use tree_sitter::Node;

use super::{addresses, parse_python, responses, CONFIG_MARKER};
use crate::verifier::eval::{carries_input, AbstractValue, Env, ListState, MapState};

/// Widens `name` across `lists`, `maps`, and `vars` (preserving taint while clearing any stale
/// constant/normalized state).
pub(super) fn widen_var(env: &mut Env, name: &str, extra: &AbstractValue) {
    let delta = extra.join(&AbstractValue::Unknown);
    env.normalized_vars.remove(name);
    env.url_facts.remove(name);
    env.obj_concrete.remove(name);
    if let Some(l) = env.lists.get(name) {
        let s = l.summary().join(&delta);
        env.lists.insert(name.to_owned(), ListState::Opaque(s));
    }
    if let Some(m) = env.maps.get(name) {
        let s = m.summary().join(&delta);
        env.maps.insert(name.to_owned(), MapState::Opaque(s));
    }
    if env.vars.contains_key(name) {
        let value = env.get_var(name);
        // Calling a method of a record leaves it a record.
        if !responses::is_record(&value) || carries_input(extra) {
            env.vars.insert(name.to_owned(), value.join(&delta));
        }
    }
}

/// Unwraps `subscript` / `attribute` / `parenthesized_expression` chains to find the root
/// `identifier` (e.g. `o["a"][0]` -> `o`, `self.cmd` -> `self`).
pub(super) fn root_identifier(mut node: Node<'_>) -> Option<Node<'_>> {
    for _ in 0..16 {
        match node.kind() {
            "identifier" => return Some(node),
            "subscript" => node = node.child_by_field_name("value")?,
            "attribute" => node = node.child_by_field_name("object")?,
            "parenthesized_expression" => node = node.named_child(0)?,
            _ => return None,
        }
    }
    None
}

/// Collects every identifier inside `node` (capped at 4,096 nodes) for loop/call havoc.
/// Returns `true` if the cap was hit so callers can mark the analysis incomplete.
pub(super) fn collect_all_identifiers(node: Node<'_>, source: &str, out: &mut Vec<String>) -> bool {
    let mut stack = vec![node];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > 4_096 {
            return true;
        }
        if cur.kind() == "identifier" {
            if let Ok(name) = cur.utf8_text(source.as_bytes()) {
                if !name.is_empty() {
                    out.push(name.to_owned());
                }
            }
            continue;
        }
        let mut c = cur.walk();
        for ch in cur.named_children(&mut c) {
            stack.push(ch);
        }
    }
    false
}

/// Collects tracked mutable containers (`lists`/`maps`) AND `Clean` variables (which may hold a
/// mutable list from `.split()` or `[..]+[..]`) appearing inside `node`.
/// Returns `true` if the 4,096-node cap was hit so callers can mark the analysis incomplete.
pub(super) fn collect_escaped_identifiers(
    node: Node<'_>,
    source: &str,
    env: &Env,
    out: &mut Vec<String>,
) -> bool {
    let mut stack = vec![node];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > 4_096 {
            return true;
        }
        if cur.kind() == "identifier" {
            if let Ok(name) = cur.utf8_text(source.as_bytes()) {
                if env.lists.contains_key(name)
                    || env.maps.contains_key(name)
                    || matches!(env.vars.get(name), Some(AbstractValue::Clean))
                {
                    out.push(name.to_owned());
                }
            }
            continue;
        }
        let mut c = cur.walk();
        for ch in cur.named_children(&mut c) {
            stack.push(ch);
        }
    }
    false
}

/// `conf.set("s", "k", v)` and `conf.get("s", "k")` on a tracked `ConfigParser`.
pub(super) fn handle_config_call(
    var: &str,
    mname: &str,
    args: &[AbstractValue],
    env: &mut Env,
) -> Option<AbstractValue> {
    let Some(MapState::Known(entries)) = env.maps.get_mut(var) else {
        return None;
    };
    if !entries.contains_key(CONFIG_MARKER) {
        return None;
    }
    let key = |args: &[AbstractValue]| {
        let (section, name) = (args.first()?.as_const_str()?, args.get(1)?.as_const_str()?);
        Some(format!("{section}\0{}", name.to_lowercase()))
    };
    match mname {
        "add_section" => Some(AbstractValue::Clean),
        "set" if args.len() == 3 => {
            // `%(other)s` pulls in the value of another key.
            let value = match &args[2] {
                AbstractValue::ConstStr(s) if s.contains('%') => AbstractValue::Unknown,
                value => value.clone(),
            };
            entries.insert(key(args)?, value);
            Some(AbstractValue::Clean)
        }
        "get" => Some(match key(args).and_then(|k| entries.get(&k).cloned()) {
            Some(value) => value,
            None => entries
                .values()
                .fold(AbstractValue::Unknown, |acc, v| acc.join(v)),
        }),
        _ => None,
    }
}

/// True when lines `from..=to` are inside one simple statement.
pub(crate) fn is_one_statement(source: &str, from: u64, to: u64) -> bool {
    let Some(tree) = parse_python(source) else {
        return false;
    };
    let Some(first) = source.lines().nth(from.saturating_sub(1) as usize) else {
        return false;
    };
    let row = from.saturating_sub(1) as usize;
    let at = tree_sitter::Point::new(row, first.len() - first.trim_start().len());
    let mut node = tree.root_node().descendant_for_point_range(at, at);
    while let Some(n) = node {
        if n.kind().ends_with("_statement") {
            return matches!(n.kind(), "expression_statement" | "return_statement")
                && n.start_position().row == row
                && n.end_position().row + 1 >= to as usize
                && n.prev_sibling().is_none_or(|p| p.end_position().row < row);
        }
        node = n.parent();
    }
    false
}

/// Returns true when a `return <expr>` expression is a dict, list, or model serialization value
/// (JSON-serialized by Flask/FastAPI/DRF, never rendered as raw HTML).
pub(super) fn is_non_html_return_expr(expr: Node<'_>, env: &Env, source: &str) -> bool {
    match expr.kind() {
        "dictionary" | "dictionary_comprehension" | "list" | "list_comprehension" => true,
        "identifier" => expr
            .utf8_text(source.as_bytes())
            .is_ok_and(|name| env.maps.contains_key(name) || env.lists.contains_key(name)),
        "tuple" | "expression_list" => expr
            .named_child(0)
            .is_some_and(|first| is_non_html_return_expr(first, env, source)),
        "call" => expr
            .child_by_field_name("function")
            .and_then(|f| f.utf8_text(source.as_bytes()).ok())
            .is_some_and(|ft| {
                matches!(ft, "dict" | "list")
                    || ft.ends_with(".model_dump")
                    || ft.ends_with(".dict")
                    || ft.ends_with(".to_dict")
            }),
        _ => false,
    }
}

pub(super) fn is_py_source_call(_func_txt: &str, obj_txt: &str, mname: &str) -> bool {
    obj_txt.contains("request.") && matches!(mname, "get" | "getlist" | "get_json" | "get_data")
}

pub(super) fn eval_py_pure_call(
    func_txt: &str,
    has_receiver: bool,
    mname: &str,
    recv: &AbstractValue,
    args: &[AbstractValue],
    kw_args: &HashMap<String, AbstractValue>,
) -> Option<AbstractValue> {
    match mname {
        "int" | "float" | "bool" | "len" if !has_receiver => Some(AbstractValue::Clean),
        "str" if !has_receiver => Some(args.first().cloned().unwrap_or(AbstractValue::Clean)),
        "Path" | "PurePath" | "PosixPath" | "WindowsPath" => {
            if args.is_empty() {
                Some(AbstractValue::Clean)
            } else {
                Some(args.iter().fold(AbstractValue::Clean, |acc, v| acc.join(v)))
            }
        }
        "unquote" | "unquote_plus" | "b64decode" | "b64encode" => {
            let input = args.first().unwrap_or(recv);
            if input.is_always_safe() {
                Some(AbstractValue::Clean)
            } else if carries_input(input) {
                Some(input.clone())
            } else {
                Some(AbstractValue::Unknown)
            }
        }
        "strip" | "lstrip" | "rstrip" | "lower" | "upper" | "title" | "encode" | "decode"
            if has_receiver =>
        {
            match recv {
                AbstractValue::ConstStr(s) => match mname {
                    "strip" => Some(AbstractValue::ConstStr(s.trim().to_owned())),
                    "lower" => Some(AbstractValue::ConstStr(s.to_lowercase())),
                    "upper" => Some(AbstractValue::ConstStr(s.to_uppercase())),
                    _ => Some(recv.clone()),
                },
                _ => Some(recv.clone()),
            }
        }
        "replace" if has_receiver => {
            if let (
                AbstractValue::ConstStr(s),
                Some(AbstractValue::ConstStr(a)),
                Some(AbstractValue::ConstStr(b)),
            ) = (recv, args.first(), args.get(1))
            {
                return Some(AbstractValue::ConstStr(s.replace(a.as_str(), b.as_str())));
            }
            // Join the replacement value `args[1]` so `":id".replace(":id", tainted)` keeps taint!
            let repl = args.get(1).unwrap_or(&AbstractValue::Unknown);
            Some(addresses::replaced_text(recv, args.first(), repl))
        }
        "split" if has_receiver => Some(if recv.is_always_safe() {
            AbstractValue::Clean
        } else {
            crate::verifier::url_safety::without_origin(recv.clone())
        }),
        "joinpath" if !recv.is_any_tainted() => crate::verifier::url_safety::joined_path(
            &std::iter::once(recv)
                .chain(args)
                .cloned()
                .collect::<Vec<_>>(),
        ),
        "join" => {
            // Handles BOTH `os.path.join(a, b)`, bare `from os.path import join; join(a, b)`,
            // AND `sep.join(items)` by folding ALL arguments (and receiver if present).
            let init = if !has_receiver || func_txt.contains("path.join") {
                if let Some(inside) = crate::verifier::url_safety::joined_path(args) {
                    return Some(inside);
                }
                AbstractValue::Clean
            } else {
                recv.clone()
            };
            let acc = args.iter().fold(init, |a, b| a.join(b));
            Some(acc)
        }
        "format" if has_receiver => {
            // Fold BOTH positional AND keyword arguments (`"SELECT {n}".format(n=tainted)`).
            if kw_args.is_empty() {
                return Some(crate::verifier::url_safety::eval_format(recv, args));
            }
            let all = args
                .iter()
                .chain(kw_args.values())
                .fold(AbstractValue::Clean, |a, b| a.join(b));
            Some(crate::verifier::url_safety::eval_format(recv, &[all]))
        }
        _ => None,
    }
}

pub(super) fn parse_python_string(raw: &str) -> Option<String> {
    let s = raw.trim();
    let stripped = s.trim_start_matches(['r', 'R', 'b', 'B', 'u', 'U', 'f', 'F']);
    for quote in ["\"\"\"", "'''", "\"", "'"] {
        if stripped.len() >= quote.len() * 2
            && stripped.starts_with(quote)
            && stripped.ends_with(quote)
        {
            return Some(stripped[quote.len()..stripped.len() - quote.len()].to_owned());
        }
    }
    None
}

/// Extracts the `block` body of a Python `except_clause`, `except_group_clause`, `else_clause`,
/// or `finally_clause`. In `tree-sitter-python` 0.25 `except_clause` has NO `"body"` field and
/// `named_child(0)` is the exception type (e.g. `ValueError`), so we explicitly find the last
/// named child whose kind is `"block"`.
pub(super) fn clause_block(clause: Node<'_>) -> Option<Node<'_>> {
    if let Some(b) = clause.child_by_field_name("body") {
        return Some(b);
    }
    let mut c = clause.walk();
    let mut last_block = None;
    for ch in clause.named_children(&mut c) {
        if ch.kind() == "block" {
            last_block = Some(ch);
        }
    }
    last_block
}
