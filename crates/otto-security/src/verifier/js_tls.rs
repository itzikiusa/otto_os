//! JavaScript connections that accept any certificate: `rejectUnauthorized` is false unless somebody
//! sets an option, is assigned later, or is switched off for the whole process. The rule pack finds
//! the plain `{ rejectUnauthorized: false }`.

use super::eval::{MethodAnalysis, SinkObservation};
use tree_sitter::Node;

const OPTION: &str = "rejectUnauthorized";
const PROCESS_SWITCH: &str = "NODE_TLS_REJECT_UNAUTHORIZED";
/// Nested expressions followed to find a default.
const MAX_DEPTH: u8 = 12;

pub(super) fn mentions(source: &str) -> bool {
    source.contains(OPTION) || source.contains(PROCESS_SWITCH)
}

/// What an expression is while no option is set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Unset<'s> {
    Undefined,
    Null,
    Bool(bool),
    Text(&'s str),
    Number(&'s str),
}

impl Unset<'_> {
    fn is_truthy(self) -> bool {
        match self {
            Self::Undefined | Self::Null => false,
            Self::Bool(value) => value,
            Self::Text(text) => !text.is_empty(),
            Self::Number(text) => text != "0",
        }
    }

    fn is_missing(self) -> bool {
        matches!(self, Self::Undefined | Self::Null)
    }
}

fn text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    source.get(node.byte_range()).unwrap_or("")
}

/// `options.tls?.verify`, `process.env.VERIFY`: somebody may have set it or not.
fn is_option(node: Node<'_>) -> bool {
    let mut at = node;
    while at.kind() == "member_expression" {
        let Some(object) = at.child_by_field_name("object") else {
            return false;
        };
        at = object;
        while at.kind() == "non_null_expression" {
            let Some(inner) = at.named_child(0) else {
                return false;
            };
            at = inner;
        }
    }
    node.kind() == "member_expression" && matches!(at.kind(), "identifier" | "this")
}

/// The value of `node` while no option is set. `None` when that is not certain.
fn unset<'s>(node: Node<'_>, source: &'s str, depth: u8) -> Option<Unset<'s>> {
    let depth = depth.checked_sub(1)?;
    let field = |name: &str| node.child_by_field_name(name);
    let value = |name: &str| unset(field(name)?, source, depth);
    match node.kind() {
        "true" => Some(Unset::Bool(true)),
        "false" => Some(Unset::Bool(false)),
        "undefined" => Some(Unset::Undefined),
        "null" => Some(Unset::Null),
        "number" => Some(Unset::Number(text(node, source))),
        "string" => Some(Unset::Text(text(node, source).trim_matches(['"', '\'']))),
        "member_expression" => is_option(node).then_some(Unset::Undefined),
        "parenthesized_expression"
        | "as_expression"
        | "satisfies_expression"
        | "non_null_expression" => unset(node.named_child(0)?, source, depth),
        "unary_expression" => {
            let argument = value("argument")?;
            match text(field("operator")?, source) {
                "!" => Some(Unset::Bool(!argument.is_truthy())),
                "typeof" => Some(Unset::Text(match argument {
                    Unset::Undefined => "undefined",
                    Unset::Null => "object",
                    Unset::Bool(_) => "boolean",
                    Unset::Text(_) => "string",
                    Unset::Number(_) => "number",
                })),
                _ => None,
            }
        }
        "ternary_expression" => {
            if value("condition")?.is_truthy() {
                value("consequence")
            } else {
                value("alternative")
            }
        }
        "binary_expression" => {
            let operator = text(field("operator")?, source);
            let left = value("left")?;
            let missing = left.is_missing();
            match operator {
                "??" if missing => value("right"),
                "||" if !left.is_truthy() => value("right"),
                "&&" if left.is_truthy() => value("right"),
                "??" | "||" | "&&" => Some(left),
                "===" => Some(Unset::Bool(left == value("right")?)),
                "!==" => Some(Unset::Bool(left != value("right")?)),
                "==" | "!=" => {
                    let right = value("right")?;
                    let equal = left == right || missing && right.is_missing();
                    Some(Unset::Bool(equal == (operator == "==")))
                }
                _ => None,
            }
        }
        "call_expression" => {
            // `Boolean(x)`, `env.bool('VERIFY', false)`, `parseBoolean(x, false)`
            let callee = text(field("function")?, source);
            let arguments = field("arguments")?;
            let count = arguments.named_child_count();
            if callee == "Boolean" && count == 1 {
                let given = unset(arguments.named_child(0)?, source, depth)?;
                return Some(Unset::Bool(given.is_truthy()));
            }
            let method = callee.rsplit('.').next().unwrap_or(callee);
            let reads_bool = method.to_ascii_lowercase().contains("bool");
            let default = arguments
                .named_child(1)
                .filter(|_| count == 2 && reads_bool)?;
            matches!(default.kind(), "true" | "false")
                .then(|| Unset::Bool(default.kind() == "true"))
        }
        _ => None,
    }
}

/// The options that `node` reads.
fn options_in<'s>(node: Node<'_>, source: &'s str) -> Vec<&'s str> {
    let mut found = Vec::new();
    let mut stack = vec![node];
    while let Some(node) = stack.pop() {
        if is_option(node) {
            found.push(text(node, source));
            continue;
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    found
}

/// The condition is about work on the program itself, not about how it runs for others.
fn is_for_developers(condition: &str) -> bool {
    let lower = condition.to_ascii_lowercase();
    ["node_env", "prod", "isdev", "develop", "debug", "test"]
        .iter()
        .any(|sign| lower.contains(sign))
}

/// The condition asks for connections without a check: `if (options.allowSelfSigned)`.
fn is_switch(condition: &str) -> bool {
    let lower = condition.to_ascii_lowercase();
    [
        "insecure",
        "ignore",
        "skip",
        "selfsigned",
        "self_signed",
        "allow",
        "disable",
        "unauthorized",
        "verify",
        "strict",
        "trust",
    ]
    .iter()
    .any(|sign| lower.contains(sign))
}

/// The conditions around `node`, up to the function it is in.
fn conditions_around<'s>(node: Node<'_>, source: &'s str) -> Vec<&'s str> {
    let mut found = Vec::new();
    let mut inner = node;
    while let Some(outer) = inner.parent() {
        let condition = match outer.kind() {
            "if_statement" | "ternary_expression" => outer.child_by_field_name("condition"),
            "binary_expression" => outer.child_by_field_name("left"),
            kind if super::polyglot::is_function_node(kind) => break,
            _ => None,
        };
        found.extend(
            condition
                .filter(|condition| condition.id() != inner.id())
                .map(|condition| text(condition, source)),
        );
        inner = outer;
    }
    found
}

/// The name that a property, variable or assignment gives its value, and the value.
fn binding<'t, 's>(node: Node<'t>, source: &'s str) -> Option<(&'s str, Node<'t>)> {
    let (name, value) = match node.kind() {
        "pair" => ("key", "value"),
        "variable_declarator" => ("name", "value"),
        "assignment_expression" => ("left", "right"),
        _ => return None,
    };
    let name = text(node.child_by_field_name(name)?, source);
    // `agent.options.rejectUnauthorized`, `process.env['NAME']`
    let name = name.trim_end_matches([']', '"', '\'']);
    let name = name.rsplit(['.', '"', '\'']).next().unwrap_or(name);
    Some((name, node.child_by_field_name(value)?))
}

/// Why connections of this program accept any certificate, when `node` is the reason.
fn weakness(node: Node<'_>, source: &str) -> Option<&'static str> {
    let (name, value) = binding(node, source)?;
    let set = node.kind() == "assignment_expression";
    if name == PROCESS_SWITCH && set {
        let off = matches!(text(value, source).trim_matches(['"', '\'']), "0");
        let around = conditions_around(node, source);
        let meant = around.iter().any(|c| is_for_developers(c) || is_switch(c));
        return (off && !meant).then_some(
            "This switches certificate checks off for every connection of the program, so anyone on the way can read and change the traffic.",
        );
    }
    if name != OPTION {
        return None;
    }
    let around = conditions_around(node, source);
    if around.iter().any(|condition| is_for_developers(condition)) {
        return None;
    }
    if value.kind() == "false" {
        // The rule pack reports the property.
        let meant = around.iter().any(|condition| is_switch(condition));
        return (set && !meant).then_some(
            "The certificate of the server is not checked, so anyone on the way can read and change the traffic.",
        );
    }
    if is_for_developers(text(value, source))
        || unset(value, source, MAX_DEPTH) != Some(Unset::Bool(false))
    {
        return None;
    }
    // `if (options.verify !== undefined) tls.rejectUnauthorized = options.verify === 'yes'`
    let options = options_in(value, source);
    let is_given = around
        .iter()
        .any(|condition| options.iter().any(|option| condition.contains(option)));
    (!options.is_empty() && !is_given).then_some(
        "The certificate of the server is only checked when somebody turns that on, so by default anyone on the way can read and change the traffic.",
    )
}

/// All such places of a file, as one entry for the whole file.
pub(super) fn check(root: Node<'_>, source: &str) -> Option<((u64, u64), MethodAnalysis)> {
    if !mentions(source) {
        return None;
    }
    let line = |row: usize| row as u64 + 1;
    let mut found = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if let Some(message) = weakness(node, source) {
            found.push(SinkObservation {
                line: line(node.start_position().row),
                cwe: "CWE-295",
                rule_id: "otto.verifier.js.certificate-not-checked",
                message,
            });
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    if found.is_empty() {
        return None;
    }
    let analysis = MethodAnalysis {
        detected_sinks: found,
        incomplete: true,
        ..MethodAnalysis::default()
    };
    let span = (
        line(root.start_position().row),
        line(root.end_position().row),
    );
    Some((span, analysis))
}

#[cfg(test)]
mod tests {
    use super::super::polyglot::{analyze_poly_source, PolyLang};

    fn hits(source: &str) -> Vec<u64> {
        let mut found: Vec<u64> = analyze_poly_source(PolyLang::TypeScript, source, None, true)
            .expect("parse")
            .iter()
            .flat_map(|(_, analysis)| &analysis.detected_sinks)
            .filter(|sink| sink.cwe == "CWE-295")
            .map(|sink| sink.line)
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    #[test]
    fn a_check_that_is_off_until_somebody_turns_it_on() {
        let option = |value: &str| {
            hits(&format!(
                "const tls = {{\n  rejectUnauthorized: {value},\n}};\n"
            ))
        };
        for open in [
            "process.env.DB_VERIFY === 'true'",
            "(options.certificate ?? 'none') !== 'none'",
            "options.verify ?? false",
            "options.verify || false",
            "!!options.verify",
            "options.verify === 'true' ? true : false",
            "typeof this.input?.verify === 'boolean' ? this.input?.verify : this.input?.verify === 'true'",
            "env.bool('DB_VERIFY', false)",
        ] {
            assert_eq!(option(open), [2], "{open}");
        }
        for closed in [
            "process.env.DB_VERIFY !== 'false'",
            "(options.certificate ?? 'all') !== 'none'",
            "options.verify ?? true",
            "!options.allowSelfSigned",
            "!options.allowSelfSigned || false",
            "process.env.INSECURE === 'true' ? false : true",
            "env.bool('DB_VERIFY', true)",
            // Node checks when the option is undefined.
            "options.verify",
            "process.env.NODE_ENV === 'production'",
            "readSetting(options.verify)",
        ] {
            assert!(option(closed).is_empty(), "{closed}");
        }
    }

    #[test]
    fn options_that_are_built_or_changed_later() {
        let helper = |test: &str, value: &str| {
            hits(&format!(
                "function sslOptions(options) {{\n  const ssl = {{ ca: options.ca }};\n  if ({test}) {{\n    ssl.rejectUnauthorized = {value};\n  }}\n  return ssl;\n}}\n"
            ))
        };
        assert_eq!(helper("options.tls", "false"), [4]);
        assert_eq!(helper("options.tls", "options.verify === 'yes'"), [4]);
        // Somebody asked for it, or it is for developers.
        assert!(helper("options.allowSelfSigned", "false").is_empty());
        assert!(helper("process.env.NODE_ENV !== 'production'", "false").is_empty());
        // The option was given.
        assert!(helper("options.verify", "options.verify === 'yes'").is_empty());
        assert!(helper("options.tls", "true").is_empty());

        let named = "const rejectUnauthorized = process.env.VERIFY === 'true';\nconnect({ ca, rejectUnauthorized });\n";
        assert_eq!(hits(named), [1]);
        assert!(hits(&named.replace("=== 'true'", "!== 'false'")).is_empty());
    }

    #[test]
    fn checks_switched_off_for_the_whole_process() {
        for open in [
            "process.env.NODE_TLS_REJECT_UNAUTHORIZED = '0';\n",
            "process.env[\"NODE_TLS_REJECT_UNAUTHORIZED\"] = \"0\";\n",
            "if (config.tls) process.env.NODE_TLS_REJECT_UNAUTHORIZED = '0';\n",
        ] {
            assert_eq!(hits(open), [1], "{open}");
        }
        for closed in [
            "process.env.NODE_TLS_REJECT_UNAUTHORIZED = '1';\n",
            "if (process.env.NODE_TLS_REJECT_UNAUTHORIZED === '0') warn();\n",
            "if (argv.insecure) process.env.NODE_TLS_REJECT_UNAUTHORIZED = '0';\n",
            "if (isDev) process.env.NODE_TLS_REJECT_UNAUTHORIZED = '0';\n",
        ] {
            assert!(hits(closed).is_empty(), "{closed}");
        }
    }
}
