//! JavaScript encryption that nobody can trust: AES without a check for changes, and an IV that is
//! the same for every message.

use std::collections::HashSet;

use super::eval::{MethodAnalysis, SinkObservation};
use super::go_safety::words_of;
use super::polyglot::is_function_node;
use tree_sitter::Node;

/// Variables followed to find a value.
const MAX_STEPS: usize = 4;
/// Words of a function that checks what it decrypts.
const CHECKS: &[&str] = &[
    "mac",
    "tag",
    "digest",
    "checksum",
    "signature",
    "verify",
    "authenticate",
];
/// Words of a function that makes a new key or IV for every message.
const FRESH: &[&str] = &["random", "salt", "nonce", "ephemeral", "counter"];
/// Words of a function that makes a key from a password.
const DERIVES: &[&str] = &[
    "derive", "key", "scrypt", "pbkdf2", "hkdf", "hash", "digest",
];

pub(super) fn mentions(source: &str) -> bool {
    source.contains("createCipheriv")
        || (source.contains("postMessage(") && (source.contains("'*'") || source.contains("\"*\"")))
}

fn text<'s>(node: Node<'_>, source: &'s str) -> &'s str {
    source.get(node.byte_range()).unwrap_or("")
}

fn line_of(node: Node<'_>) -> u64 {
    node.start_position().row as u64 + 1
}

fn has_word(code: &str, words: &[&str]) -> bool {
    words_of(code)
        .iter()
        .any(|word| words.contains(&word.as_str()))
}

/// The function around `node`: the nearest one, or the outermost.
fn function_around(node: Node<'_>, outermost: bool) -> Option<Node<'_>> {
    let mut found = None;
    let mut at = node.parent();
    while let Some(outer) = at {
        if is_function_node(outer.kind()) {
            found = Some(outer);
            if !outermost {
                break;
            }
        }
        at = outer.parent();
    }
    found
}

/// `createCipheriv(algorithm, key, iv)`
#[derive(Clone, Copy)]
struct Cipher<'t> {
    call: Node<'t>,
    encrypts: bool,
}

impl<'t> Cipher<'t> {
    fn new(call: Node<'t>, source: &str) -> Option<Self> {
        let callee = text(call.child_by_field_name("function")?, source);
        let encrypts = match callee.rsplit('.').next()? {
            "createCipheriv" => true,
            "createDecipheriv" => false,
            _ => return None,
        };
        Some(Self { call, encrypts })
    }

    fn argument(self, at: u32) -> Option<Node<'t>> {
        self.call.child_by_field_name("arguments")?.named_child(at)
    }
}

struct File<'t, 's> {
    source: &'s str,
    /// Name or pattern and value of each variable.
    variables: Vec<(Node<'t>, Node<'t>)>,
}

impl<'t, 's> File<'t, 's> {
    fn text(&self, node: Node<'_>) -> &'s str {
        text(node, self.source)
    }

    /// The value that a variable got where it was declared, or `node` itself.
    fn value_of(&self, node: Node<'t>) -> Node<'t> {
        let mut at = node;
        for _ in 0..MAX_STEPS {
            if at.kind() != "identifier" {
                break;
            }
            let name = self.text(at);
            let declared = self.variables.iter().filter(|(variable, _)| {
                variable.kind() == "identifier"
                    && self.text(*variable) == name
                    && function_around(*variable, false).is_none_or(|scope| {
                        scope.start_byte() <= node.start_byte()
                            && node.end_byte() <= scope.end_byte()
                    })
            });
            let Some((_, value)) = declared.max_by_key(|(variable, _)| variable.start_byte())
            else {
                break;
            };
            at = *value;
        }
        at
    }

    /// The name of the algorithm in small letters, when the file shows it.
    fn algorithm(&self, cipher: Cipher<'t>) -> Option<String> {
        let value = self.value_of(cipher.argument(0)?);
        (value.kind() == "string").then(|| {
            self.text(value)
                .trim_matches(['"', '\''])
                .to_ascii_lowercase()
        })
    }

    /// The mode only hides the text. Whoever changes the encrypted bytes changes what comes out.
    fn is_unchecked(&self, cipher: Cipher<'t>) -> bool {
        self.algorithm(cipher).is_some_and(|name| {
            let hides_only = ["-cbc", "-ctr", "-cfb", "-ofb"]
                .iter()
                .any(|mode| name.contains(mode));
            (hides_only || matches!(name.as_str(), "aes128" | "aes192" | "aes256"))
                && !name.contains("hmac")
        })
    }

    /// The IV is written in the code, or comes from the same derivation as the key.
    fn has_fixed_iv(&self, cipher: Cipher<'t>) -> bool {
        let around = function_around(cipher.call, true).map_or(self.source, |node| self.text(node));
        let wraps_key = self
            .algorithm(cipher)
            .is_some_and(|name| name.contains("wrap"));
        if wraps_key || has_word(around, FRESH) {
            return false;
        }
        let (Some(key), Some(iv)) = (cipher.argument(1), cipher.argument(2)) else {
            return false;
        };
        self.is_written_out(self.value_of(iv), around) || self.is_part_of_key(key, iv)
    }

    fn is_written_out(&self, value: Node<'t>, around: &str) -> bool {
        let first = value
            .child_by_field_name("arguments")
            .and_then(|list| list.named_child(0));
        match value.kind() {
            "string" => self.text(value).len() > 2,
            "call_expression" => {
                let callee = value
                    .child_by_field_name("function")
                    .map_or("", |callee| self.text(callee));
                let given = first.map(|node| self.value_of(node));
                match callee {
                    "Buffer.from" => given
                        .is_some_and(|node| node.kind() == "string" && self.text(node).len() > 2),
                    "Buffer.alloc" => !is_filled(around),
                    _ => false,
                }
            }
            "new_expression" => {
                let made = value
                    .child_by_field_name("constructor")
                    .map_or("", |name| self.text(name));
                made == "Uint8Array"
                    && first.is_some_and(|node| node.kind() == "number")
                    && !is_filled(around)
            }
            _ => false,
        }
    }

    /// `const { key, iv } = derive(password)`, or both cut from one derived value.
    fn is_part_of_key(&self, key: Node<'t>, iv: Node<'t>) -> bool {
        let derives = |value: Node<'t>| {
            let call = match value.kind() {
                "await_expression" => value.named_child(0),
                _ => Some(value),
            };
            call.filter(|call| call.kind() == "call_expression")
                .and_then(|call| call.child_by_field_name("function"))
                .is_some_and(|callee| has_word(self.text(callee), DERIVES))
        };
        let scope = function_around(iv, false).map(|node| node.byte_range());
        let together = self.variables.iter().any(|(pattern, value)| {
            let names: HashSet<&str> = self
                .text(*pattern)
                .split(|c: char| !(c.is_alphanumeric() || matches!(c, '_' | '$')))
                .collect();
            matches!(pattern.kind(), "object_pattern" | "array_pattern")
                && function_around(*pattern, false).map(|node| node.byte_range()) == scope
                && key.kind() == "identifier"
                && iv.kind() == "identifier"
                && names.contains(self.text(key))
                && names.contains(self.text(iv))
                && derives(*value)
        });
        let whole = |node: Node<'t>| {
            let value = self.value_of(node);
            let callee = value.child_by_field_name("function")?;
            let method = self.text(callee.child_by_field_name("property")?);
            let object = callee.child_by_field_name("object")?;
            (matches!(method, "subarray" | "slice") && object.kind() == "identifier")
                .then_some(object)
        };
        let cut = match (whole(key), whole(iv)) {
            (Some(key), Some(iv)) => self.text(key) == self.text(iv) && derives(self.value_of(iv)),
            _ => false,
        };
        together || cut
    }

    /// The function around `cipher` looks at a tag, a hash or a signature. The hash that makes the key
    /// is none.
    fn checks_text(&self, cipher: Cipher<'t>) -> bool {
        let around = function_around(cipher.call, true).map_or(self.source, |node| self.text(node));
        has_word(&around.replace(".digest(", "("), CHECKS)
    }
}

/// Detect wrapper methods/functions that default `targetOrigin = '*'` and pass it to a
/// cross-window `postMessage(msg, targetOrigin)` call (e.g. `window.top.postMessage` /
/// `window.parent.postMessage` / `opener.postMessage`) with a non-literal message payload.
fn check_default_wildcard_postmessage(
    root: Node<'_>,
    source: &str,
    found: &mut Vec<SinkObservation>,
) {
    if !source.contains("postMessage(") || (!source.contains("'*'") && !source.contains("\"*\"")) {
        return;
    }
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if is_function_node(node.kind()) {
            let wildcard_params = default_wildcard_params(node, source);
            if !wildcard_params.is_empty() {
                if let Some(body) = node.child_by_field_name("body") {
                    let mut inner = vec![body];
                    while let Some(cur) = inner.pop() {
                        if cur.id() != node.id() && is_function_node(cur.kind()) {
                            continue;
                        }
                        if cur.kind() == "call_expression" {
                            if let (Some(callee), Some(args)) = (
                                cur.child_by_field_name("function"),
                                cur.child_by_field_name("arguments"),
                            ) {
                                let callee_txt = text(callee, source).trim();
                                let is_post_msg = callee_txt.ends_with(".postMessage");
                                let target_obj = callee_txt
                                    .strip_suffix(".postMessage")
                                    .unwrap_or("")
                                    .trim_end_matches('?');
                                // Cross-window targets (`parent`, `top`, `opener`, `window.top`,
                                // `this.window.top`, etc.); skip own `window.postMessage` and
                                // owned `contentWindow.postMessage`.
                                let cross_window = ["top", "parent", "opener"].iter().any(|w| {
                                    target_obj == *w || target_obj.ends_with(&format!(".{w}"))
                                }) && !target_obj.ends_with("contentWindow");
                                if is_post_msg && cross_window {
                                    if let (Some(msg_arg), Some(origin_arg)) =
                                        (args.named_child(0), args.named_child(1))
                                    {
                                        let origin_is_wildcard = origin_arg.kind() == "identifier"
                                            && wildcard_params
                                                .contains(text(origin_arg, source).trim());
                                        let msg_is_literal = matches!(
                                            msg_arg.kind(),
                                            "string" | "number" | "true" | "false" | "null"
                                        );
                                        if origin_is_wildcard && !msg_is_literal {
                                            found.push(SinkObservation {
                                                line: line_of(cur),
                                                cwe: "CWE-345",
                                                rule_id: "otto.verifier.js.wildcard-postmessage",
                                                message: "Cross-window postMessage() defaults targetOrigin to '*', allowing any embedding origin to receive the message.",
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        inner.extend(cur.named_children(&mut cur.walk()));
                    }
                }
            }
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
}

/// Extract parameter names whose default value is literal `'*'` or `"*"`.
fn default_wildcard_params<'s>(fn_node: Node<'_>, source: &'s str) -> HashSet<&'s str> {
    let mut out = HashSet::new();
    let Some(params) = fn_node.child_by_field_name("parameters") else {
        return out;
    };
    let mut cursor = params.walk();
    for p in params.named_children(&mut cursor) {
        let (lhs, rhs) = match p.kind() {
            "assignment_pattern" => (
                p.child_by_field_name("left"),
                p.child_by_field_name("right"),
            ),
            "required_parameter" | "optional_parameter" => (
                p.child_by_field_name("pattern"),
                p.child_by_field_name("value"),
            ),
            _ => (None, None),
        };
        if let (Some(l), Some(r)) = (lhs, rhs) {
            let val = text(r, source).trim();
            if val == "'*'" || val == "\"*\"" {
                let name = text(l, source).trim();
                if !name.is_empty() {
                    out.insert(name);
                }
            }
        }
    }
    out
}

/// The empty bytes get their content later.
fn is_filled(around: &str) -> bool {
    [
        "andomFill",
        "getRandomValues",
        ".write",
        ".copy(",
        ".set(",
        ".fill(",
    ]
    .iter()
    .any(|call| around.contains(call))
}

/// All such places of a file, as one entry for the whole file.
pub(super) fn check(root: Node<'_>, source: &str) -> Option<((u64, u64), MethodAnalysis)> {
    if !mentions(source) {
        return None;
    }
    let mut file = File {
        source,
        variables: Vec::new(),
    };
    let mut ciphers = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "call_expression" => ciphers.extend(Cipher::new(node, source)),
            "variable_declarator" => {
                let field = |name: &str| node.child_by_field_name(name);
                file.variables.extend(field("name").zip(field("value")));
            }
            _ => {}
        }
        stack.extend(node.named_children(&mut node.walk()));
    }
    let mut found = Vec::new();
    for cipher in ciphers.iter().filter(|cipher| cipher.encrypts) {
        if file.has_fixed_iv(*cipher) {
            found.push(SinkObservation {
                line: line_of(cipher.call),
                cwe: "CWE-329",
                rule_id: "otto.verifier.js.fixed-iv",
                message: "Every message is encrypted with the same IV, so equal texts give equal results and one known text can open others.",
            });
        }
    }
    // A file that only decrypts reads old data, and a file with an HMAC checks it somewhere.
    let writes = ciphers
        .iter()
        .any(|cipher| cipher.encrypts && file.is_unchecked(*cipher));
    if writes && !source.to_ascii_lowercase().contains("hmac") {
        let mut functions = HashSet::new();
        for cipher in ciphers.iter().filter(|cipher| !cipher.encrypts) {
            let function = function_around(cipher.call, true).map(|node| node.id());
            if file.is_unchecked(*cipher)
                && !file.checks_text(*cipher)
                && functions.insert(function)
            {
                found.push(SinkObservation {
                    line: line_of(cipher.call),
                    cwe: "CWE-353",
                    rule_id: "otto.verifier.js.cipher-without-check",
                    message: "The text is decrypted without a check that nobody changed it. AES in this mode does not notice changes.",
                });
            }
        }
    }
    check_default_wildcard_postmessage(root, source, &mut found);
    if found.is_empty() {
        return None;
    }
    let analysis = MethodAnalysis {
        detected_sinks: found,
        incomplete: true,
        ..MethodAnalysis::default()
    };
    Some((
        (line_of(root), root.end_position().row as u64 + 1),
        analysis,
    ))
}

#[cfg(test)]
mod tests {
    use super::super::polyglot::{analyze_poly_source, PolyLang};

    /// Lines with this weakness.
    fn hits(cwe: &str, lines: &[&str]) -> Vec<u64> {
        let source = lines.join("\n");
        let mut found: Vec<u64> = analyze_poly_source(PolyLang::TypeScript, &source, None, true)
            .expect("parse")
            .iter()
            .flat_map(|(_, analysis)| &analysis.detected_sinks)
            .filter(|sink| sink.cwe == cwe)
            .map(|sink| sink.line)
            .collect();
        found.sort_unstable();
        found.dedup();
        found
    }

    #[test]
    fn stored_text_is_decrypted_without_a_check() {
        let file = |algorithm: &str, check: &str| {
            let first = format!("const ALGORITHM = '{algorithm}';");
            hits(
                "CWE-353",
                &[
                    first.as_str(),
                    "export function encrypt(text: string) {",
                    "  const iv = crypto.randomBytes(16);",
                    "  const cipher = crypto.createCipheriv(ALGORITHM, KEY, iv);",
                    "  return iv.toString('hex') + ':' + cipher.update(text, 'utf8', 'hex') + cipher.final('hex');",
                    "}",
                    "export function decrypt(stored: string) {",
                    "  const key = createHash('sha256').update(SECRET).digest();",
                    "  const [iv, text, seal] = stored.split(':');",
                    check,
                    "  const decipher = crypto.createDecipheriv(",
                    "    ALGORITHM, key, Buffer.from(iv, 'hex'));",
                    "  return decipher.update(text, 'hex', 'utf8') + decipher.final('utf8');",
                    "}",
                ],
            )
        };
        for open in ["aes-256-cbc", "aes-256-ctr", "AES-128-CBC", "aes256"] {
            assert_eq!(file(open, ""), [11], "{open}");
        }
        assert!(file("aes-256-gcm", "").is_empty());
        assert!(file(
            "aes-256-cbc",
            "  if (!isSame(seal, tagOf(iv, text))) throw new Error();"
        )
        .is_empty());
        assert!(file("aes-256-cbc", "  if (createHmac('sha256', key).update(text).digest('hex') !== seal) throw new Error();").is_empty());
    }

    #[test]
    fn old_data_may_still_be_read() {
        let old = [
            "export function readOld(key, iv, text) {",
            "  const decipher = createDecipheriv('aes-256-cbc', key, iv);",
            "  return decipher.update(text, 'hex', 'utf8') + decipher.final('utf8');",
            "}",
            "export function encrypt(key, iv, text) {",
            "  return createCipheriv('aes-256-gcm', key, iv).update(text);",
            "}",
        ];
        assert!(hits("CWE-353", &old).is_empty());
    }

    #[test]
    fn the_same_iv_for_every_message() {
        let encrypt = |setup: &str, iv: &str| {
            let call = format!("  return createCipheriv('aes-256-cbc', key, {iv}).update(text);");
            hits(
                "CWE-329",
                &[
                    "const FIXED = 'abcdefghijklmnop';",
                    "function encrypt(text) {",
                    setup,
                    call.as_str(),
                    "}",
                ],
            )
        };
        for (setup, iv) in [
            ("", "'abcdefghijklmnop'"),
            ("", "FIXED"),
            ("", "Buffer.from(FIXED, 'utf8')"),
            ("", "Buffer.alloc(16)"),
            ("  const iv = new Uint8Array(16);", "iv"),
            ("  const { key, iv } = deriveKeyAndIv(process.env.SECRET);", "iv"),
            ("  const all = scryptSync(password, '', 48); const key = all.subarray(0, 32); const iv = all.subarray(32);", "iv"),
        ] {
            assert_eq!(encrypt(setup, iv), [4], "{setup} {iv}");
        }
        for (setup, iv) in [
            ("  const iv = randomBytes(16);", "iv"),
            ("  const iv = Buffer.alloc(16); randomFillSync(iv);", "iv"),
            (
                "  const { key, iv } = deriveKeyAndIv(process.env.SECRET, salt);",
                "iv",
            ),
            ("  const { key, iv } = message;", "iv"),
            ("", "iv"),
            // ECB has none.
            ("", "''"),
            ("", "null"),
        ] {
            assert!(encrypt(setup, iv).is_empty(), "{setup} {iv}");
        }
    }
}
