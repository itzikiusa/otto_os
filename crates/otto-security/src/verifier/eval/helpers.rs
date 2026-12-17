//! Pure helper functions for the Stage-2 Java abstract interpreter and shared lattice.

use std::collections::HashSet;

use tree_sitter::Node;

use super::{AbstractValue, Env, CWE_MASK_CRLF, CWE_MASK_XSS, MAX_PREPASS_NODES};

/// Tracks per-method OWASP-sound XXE hardening state on JDK XML factories
/// (`DocumentBuilderFactory`, `SAXParserFactory`, `XMLInputFactory`) and derived parsers.
///
/// Soundness rules (OWASP XXE Prevention Cheat Sheet):
/// - `XMLConstants.FEATURE_SECURE_PROCESSING = true` alone does NOT disable external entities.
/// - `ACCESS_EXTERNAL_SCHEMA = ""` alone does NOT disable `ACCESS_EXTERNAL_DTD`.
/// - `external-general-entities = false` alone, `external-parameter-entities = false` alone, or
///   `load-external-dtd = false` alone leaves XXE open; **both** `external-general-entities = false`
///   AND `external-parameter-entities = false` must be set together.
/// - Complete single-call mitigations: `disallow-doctype-decl == true`,
///   `ACCESS_EXTERNAL_DTD == ""`, or on `XMLInputFactory`: `SUPPORT_DTD == false` or
///   `IS_SUPPORTING_EXTERNAL_ENTITIES == false`.
/// - Any subsequent call re-enabling (or passing a non-constant/unsafe value for) one of these
///   controls invalidates prior hardening on that factory.
#[derive(Debug, Default)]
pub(super) struct JavaXxeFactoryState {
    safe_factories: HashSet<String>,
    no_ext_general: HashSet<String>,
    no_ext_param: HashSet<String>,
    safe_yaml_instances: HashSet<String>,
}

impl JavaXxeFactoryState {
    pub(super) fn is_safe(&self, var: &str) -> bool {
        self.safe_factories.contains(var)
    }

    pub(super) fn mark_derived_safe(&mut self, var: String) {
        self.safe_factories.insert(var);
    }

    pub(super) fn is_safe_yaml(&self, var: &str) -> bool {
        self.safe_yaml_instances.contains(var)
    }

    pub(super) fn mark_safe_yaml(&mut self, var: String) {
        self.safe_yaml_instances.insert(var);
    }

    pub(super) fn clear_var(&mut self, var: &str) {
        self.safe_factories.remove(var);
        self.no_ext_general.remove(var);
        self.no_ext_param.remove(var);
        self.safe_yaml_instances.remove(var);
    }

    pub(super) fn apply_config(
        &mut self,
        root: &str,
        recv_class: Option<&str>,
        mname: &str,
        first_arg_raw: &str,
        args: &[AbstractValue],
        conditional: bool,
    ) {
        if root.is_empty() {
            return;
        }
        let key_lower = match args.first() {
            Some(AbstractValue::ConstStr(s)) => s.to_ascii_lowercase(),
            _ => String::new(),
        };
        let raw_upper = first_arg_raw.to_ascii_uppercase();
        let val = args.get(1);

        // 1. `disallow-doctype-decl`: complete single-call mitigation only when explicitly `true`.
        if mname == "setFeature" && key_lower.contains("disallow-doctype-decl") {
            if !conditional && matches!(val, Some(AbstractValue::ConstBool(true))) {
                self.safe_factories.insert(root.to_owned());
            } else {
                self.safe_factories.remove(root);
            }
            return;
        }

        // 2. `ACCESS_EXTERNAL_DTD`: complete single-call mitigation only when explicitly `""`.
        //    `ACCESS_EXTERNAL_SCHEMA` / `ACCESS_EXTERNAL_STYLESHEET` alone do NOT harden DTDs.
        if matches!(mname, "setAttribute" | "setProperty")
            && (key_lower.contains("accessexternaldtd")
                || raw_upper.contains("ACCESS_EXTERNAL_DTD"))
        {
            if !conditional
                && matches!(val, Some(AbstractValue::ConstStr(v)) if v.trim().is_empty())
            {
                self.safe_factories.insert(root.to_owned());
            } else {
                self.safe_factories.remove(root);
            }
            return;
        }

        // 3. `XMLInputFactory` StAX properties: `SUPPORT_DTD == false` or
        //    `IS_SUPPORTING_EXTERNAL_ENTITIES == false`.
        if mname == "setProperty" && recv_class == Some("XMLInputFactory") {
            let is_support_dtd =
                key_lower.contains("supportdtd") || raw_upper.contains("SUPPORT_DTD");
            let is_ext_entities = key_lower.contains("issupportingexternalentities")
                || raw_upper.contains("IS_SUPPORTING_EXTERNAL_ENTITIES");
            if is_support_dtd || is_ext_entities {
                if !conditional && matches!(val, Some(AbstractValue::ConstBool(false))) {
                    self.safe_factories.insert(root.to_owned());
                } else {
                    self.safe_factories.remove(root);
                }
            }
            return;
        }

        // 4. Two-call mitigation on DocumentBuilderFactory / SAXParserFactory: BOTH
        //    `external-general-entities = false` AND `external-parameter-entities = false`.
        if mname == "setFeature" && key_lower.contains("external-general-entities") {
            if !conditional && matches!(val, Some(AbstractValue::ConstBool(false))) {
                self.no_ext_general.insert(root.to_owned());
                if self.no_ext_param.contains(root) {
                    self.safe_factories.insert(root.to_owned());
                }
            } else {
                self.no_ext_general.remove(root);
                self.safe_factories.remove(root);
            }
            return;
        }
        if mname == "setFeature" && key_lower.contains("external-parameter-entities") {
            if !conditional && matches!(val, Some(AbstractValue::ConstBool(false))) {
                self.no_ext_param.insert(root.to_owned());
                if self.no_ext_general.contains(root) {
                    self.safe_factories.insert(root.to_owned());
                }
            } else {
                self.no_ext_param.remove(root);
                self.safe_factories.remove(root);
            }
        }
    }
}

/// Returns true when a Java `object_creation_expression` constructs a SnakeYAML `Yaml`
/// instance with a `SafeConstructor` (e.g. `new Yaml(new SafeConstructor(new LoaderOptions()))`).
pub(super) fn is_safe_snakeyaml_ctor(val_node: Node<'_>, source: &str) -> bool {
    if val_node.kind() != "object_creation_expression" {
        return false;
    }
    let ty = val_node
        .child_by_field_name("type")
        .and_then(|n| n.utf8_text(source.as_bytes()).ok())
        .map(simple_type_name)
        .unwrap_or_default();
    if ty != "Yaml" {
        return false;
    }
    let Some(first_arg) = val_node
        .child_by_field_name("arguments")
        .and_then(|al| al.named_child(0))
    else {
        return false;
    };
    first_arg.kind() == "object_creation_expression"
        && first_arg
            .child_by_field_name("type")
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            .map(simple_type_name)
            .is_some_and(|t| t == "SafeConstructor")
}

/// Validates that a `startsWith`/`HasPrefix`/`startswith` base prefix cannot be trivially bypassed:
/// - Rejects root-only prefixes (`"/"`, `"\\"`, `"."`, `""`),
/// - Rejects sibling-directory bypass prefixes without a trailing path separator (`"/data"`
///   matches `"/data-secret"`),
/// - Never falls back to arbitrary raw text for `Clean` / ternary / tuple expressions; accepts
///   only a constant string ending with `/` or `\`, or a non-tainted expression that explicitly
///   appends a path separator (`+ path.sep`, `+ os.sep`, `+ File.separator`, `+ "/"`).
pub(crate) fn is_nontrivial_base_prefix(val: &AbstractValue, raw_text: &str) -> bool {
    match val {
        AbstractValue::ConstStr(s) => {
            let trimmed = s.trim();
            trimmed.len() > 1
                && (trimmed.ends_with('/') || trimmed.ends_with('\\'))
                && trimmed != "./"
                && trimmed != ".\\"
        }
        AbstractValue::Tainted => false,
        _ => {
            let compact: String = raw_text.chars().filter(|c| !c.is_whitespace()).collect();
            if compact.contains('?')
                || compact.contains("if")
                || compact.starts_with('(')
                || compact.starts_with('[')
            {
                return false;
            }
            compact.ends_with("+path.sep")
                || compact.ends_with("+os.sep")
                || compact.ends_with("+os.path.sep")
                || compact.ends_with("+File.separator")
                || compact.ends_with("+string(os.PathSeparator)")
                || compact.ends_with("+\"/\"")
                || compact.ends_with("+'/'")
                || compact.ends_with("+\"\\\\\"")
        }
    }
}

/// Returns the CWE bitmask sanitized by standard JDK (`URLEncoder`) or framework/library
/// security encoders (strictly exact known receivers, never bare names or loose suffixes).
pub(super) fn standard_sanitizer_mask(obj_txt: &str, mname: &str) -> Option<u16> {
    let obj = obj_txt.trim();
    if mname == "encode"
        && super::super::frameworks::java::is_exact_class_receiver(obj, "URLEncoder")
    {
        // URL-component encoding neutralizes HTML markup and CR/LF, NEVER open redirect.
        return Some(CWE_MASK_CRLF | CWE_MASK_XSS);
    }
    super::super::frameworks::java::framework_sanitizer_mask(obj, mname)
}

pub(crate) fn is_weak_hash_algorithm(alg: &str) -> bool {
    let norm = alg.trim().to_ascii_uppercase().replace(['-', '_'], "");
    matches!(norm.as_str(), "MD2" | "MD4" | "MD5" | "SHA1" | "SHA")
}

pub(super) fn is_request_type(ty: &str) -> bool {
    matches!(
        ty,
        "HttpServletRequest"
            | "ServletRequest"
            | "HttpServletRequestWrapper"
            | "MultipartHttpServletRequest"
            | "Cookie"
    ) || super::super::frameworks::java::is_framework_request_type(ty)
}

pub(super) fn is_list_type(ty: &str) -> bool {
    matches!(ty, "List" | "ArrayList" | "LinkedList" | "Vector" | "Stack")
}

pub(super) fn is_map_type(ty: &str) -> bool {
    matches!(
        ty,
        "Map" | "HashMap" | "Hashtable" | "LinkedHashMap" | "TreeMap" | "ConcurrentHashMap"
    )
}

pub(crate) fn simple_type_name(raw: &str) -> String {
    let no_generics = raw.split('<').next().unwrap_or(raw).trim();
    let no_arr = no_generics.trim_end_matches("[]").trim();
    no_arr
        .rsplit('.')
        .next()
        .unwrap_or(no_arr)
        .trim()
        .to_owned()
}

pub(super) fn switch_has_nested_break(switch_body: Node<'_>) -> bool {
    let mut stack = vec![switch_body];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > MAX_PREPASS_NODES {
            return true;
        }
        if cur.kind() == "break_statement" {
            // A direct child of `switch_block_statement_group` is a normal arm terminator;
            // any `break` nested inside `if` / `try` / inner block splits control flow.
            if cur.parent().map(|p| p.kind()) != Some("switch_block_statement_group") {
                return true;
            }
        }
        // Do not descend into inner switches or loops whose `break` targets that inner construct.
        if matches!(
            cur.kind(),
            "switch_expression"
                | "for_statement"
                | "enhanced_for_statement"
                | "while_statement"
                | "do_statement"
        ) && cur != switch_body
        {
            continue;
        }
        let mut c = cur.walk();
        for ch in cur.named_children(&mut c) {
            stack.push(ch);
        }
    }
    false
}

pub(super) fn has_modifier_token(node: Node<'_>, source: &str, tokens: &[&str]) -> bool {
    let mut c = node.walk();
    for ch in node.named_children(&mut c) {
        if ch.kind() == "modifiers" {
            let txt = ch.utf8_text(source.as_bytes()).unwrap_or("");
            if txt.split_whitespace().any(|t| tokens.contains(&t)) {
                return true;
            }
        }
    }
    false
}

/// Returns true if a Java method cannot be dynamically overridden by a subclass
/// (`private`, `static`, `final` method, or declared inside a `final` class).
pub(super) fn is_non_overridable_method(method: Node<'_>, source: &str) -> bool {
    if has_modifier_token(method, source, &["private", "static", "final"]) {
        return true;
    }
    let mut cur = method.parent();
    while let Some(p) = cur {
        if p.kind() == "class_declaration" {
            return has_modifier_token(p, source, &["final"]);
        }
        cur = p.parent();
    }
    false
}

pub(super) fn extract_java_package(source: &str) -> Option<&str> {
    for line in source.lines().take(40) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("package ") {
            if let Some(pkg) = rest.strip_suffix(';') {
                return Some(pkg.trim());
            }
        }
    }
    None
}

/// Returns true if `caller_src`'s package, explicit receiver qualification, or imports
/// prevent resolving `class_name` to `target_src`:
/// - An explicit qualified package (`com.other.QueryText`) must match `target_pkg`.
/// - An explicit single-type import (`import foo.Bar;`) must match `target_pkg`.
/// - Otherwise (same-package or wildcard import), `target_pkg` must match `caller_pkg` so
///   wildcard-imported library classes or unindexed same-package classes can never alias a
///   different-package repository class.
pub(super) fn imports_conflict_with_class(
    caller_src: &str,
    class_name: &str,
    explicit_pkg: Option<&str>,
    target_src: &str,
) -> bool {
    let target_pkg = extract_java_package(target_src);
    if let Some(pkg) = explicit_pkg {
        return target_pkg != Some(pkg);
    }
    let suffix = format!(".{class_name};");
    for line in caller_src.lines().take(120) {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("import ") {
            let rest = rest.trim();
            if rest.starts_with("static ") {
                continue;
            }
            if let Some(imported_pkg) = rest.strip_suffix(&suffix) {
                return target_pkg != Some(imported_pkg.trim());
            }
        }
    }
    extract_java_package(caller_src) != target_pkg
}

pub(super) fn find_class_in_tree<'a>(
    root: Node<'a>,
    source: &'a str,
    class_name: &str,
) -> Option<Node<'a>> {
    let mut stack = vec![root];
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > MAX_PREPASS_NODES {
            return None;
        }
        if cur.kind() == "class_declaration" {
            let cname = cur
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                .unwrap_or("");
            if cname == class_name {
                return Some(cur);
            }
        }
        let mut cursor = cur.walk();
        for ch in cur.named_children(&mut cursor) {
            stack.push(ch);
        }
    }
    None
}

pub(super) fn find_method_in_tree<'a>(
    root: Node<'a>,
    source: &'a str,
    name: &str,
    arity: usize,
) -> Option<Node<'a>> {
    let mut stack = vec![root];
    let mut matched: Option<Node<'a>> = None;
    let mut visited = 0usize;
    while let Some(cur) = stack.pop() {
        visited += 1;
        if visited > MAX_PREPASS_NODES {
            return None;
        }
        if cur.kind() == "method_declaration" {
            let mname = cur
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                .unwrap_or("");
            if mname == name {
                let param_count = cur
                    .child_by_field_name("parameters")
                    .map(|p| {
                        let mut pc = p.walk();
                        p.named_children(&mut pc)
                            .filter(|c| matches!(c.kind(), "formal_parameter" | "spread_parameter"))
                            .count()
                    })
                    .unwrap_or(0);
                if param_count == arity {
                    if matched.is_some() {
                        return None;
                    }
                    matched = Some(cur);
                }
            }
        }
        let mut cursor = cur.walk();
        for ch in cur.named_children(&mut cursor) {
            stack.push(ch);
        }
    }
    matched
}

pub(super) fn has_class_body(node: Node<'_>) -> Option<Node<'_>> {
    let mut c = node.walk();
    let found = node
        .named_children(&mut c)
        .find(|ch| ch.kind() == "class_body");
    found
}

pub(super) fn clear_var_to_unknown(name: &str, env: &mut Env) {
    if name.is_empty() {
        return;
    }
    env.vars.insert(name.to_owned(), AbstractValue::Unknown);
    env.normalized_vars.remove(name);
    env.obj_concrete.remove(name);
    env.lists.remove(name);
    env.maps.remove(name);
    env.builders.remove(name);
}

pub(super) fn enclosing_class_body(node: Node<'_>) -> Option<Node<'_>> {
    let mut cur = node.parent();
    while let Some(p) = cur {
        if matches!(
            p.kind(),
            "class_declaration" | "enum_declaration" | "record_declaration"
        ) {
            return p.child_by_field_name("body");
        }
        cur = p.parent();
    }
    None
}

/// Binds ONLY direct `field_declaration` children of the enclosing `class_body` (capped at
/// `MAX_PREPASS_NODES`), never descending into nested classes or methods.
pub(super) fn bind_class_fields(
    class_body: Node<'_>,
    source: &str,
    instance_has_request: bool,
    env: &mut Env,
) {
    let mut bc = class_body.walk();
    for (visited, cur) in class_body.named_children(&mut bc).enumerate() {
        if visited >= MAX_PREPASS_NODES {
            break;
        }
        if cur.kind() != "field_declaration" {
            continue;
        }
        let field_txt = cur.utf8_text(source.as_bytes()).unwrap_or("");
        let is_final = field_txt.split_whitespace().any(|tok| tok == "final");
        let ty = cur
            .child_by_field_name("type")
            .and_then(|n| n.utf8_text(source.as_bytes()).ok())
            .map(simple_type_name)
            .unwrap_or_default();
        let mut c = cur.walk();
        for ch in cur.named_children(&mut c) {
            if ch.kind() == "variable_declarator" {
                if let Some(name_n) = ch.child_by_field_name("name") {
                    let name = name_n.utf8_text(source.as_bytes()).unwrap_or("").to_owned();
                    if !name.is_empty() {
                        env.var_types.insert(name.clone(), ty.clone());
                        if is_request_type(&ty) && instance_has_request {
                            env.vars.insert(name, AbstractValue::Tainted);
                        } else if is_final {
                            if let Some(val_n) = ch.child_by_field_name("value") {
                                let txt = val_n.utf8_text(source.as_bytes()).unwrap_or("");
                                if let Some(s) = parse_java_string(txt) {
                                    env.vars.insert(name, AbstractValue::ConstStr(s));
                                } else if let Some(n) = parse_java_int(txt) {
                                    env.vars.insert(name, AbstractValue::ConstInt(n));
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}

pub(super) fn bind_callee_params(
    target: Node<'_>,
    callee_src: &str,
    args: &[AbstractValue],
    arg_list: Option<Node<'_>>,
    caller_src: &str,
    caller_env: &Env,
    callee_env: &mut Env,
) {
    let Some(params) = target.child_by_field_name("parameters") else {
        return;
    };
    let caller_arg_nodes: Vec<Node<'_>> = arg_list
        .map(|al| {
            let mut c = al.walk();
            al.named_children(&mut c).collect()
        })
        .unwrap_or_default();
    let mut pc = params.walk();
    let mut idx = 0usize;
    for ch in params.named_children(&mut pc) {
        if !matches!(ch.kind(), "formal_parameter" | "spread_parameter") {
            continue;
        }
        let ty = ch
            .child_by_field_name("type")
            .and_then(|n| n.utf8_text(callee_src.as_bytes()).ok())
            .map(simple_type_name)
            .unwrap_or_default();
        let name = ch
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(callee_src.as_bytes()).ok())
            .unwrap_or("")
            .to_owned();
        if !name.is_empty() {
            if !ty.is_empty() {
                callee_env.var_types.insert(name.clone(), ty);
            }
            if let Some(arg_val) = args.get(idx) {
                callee_env.vars.insert(name.clone(), arg_val.clone());
            }
            if let Some(arg_node) = caller_arg_nodes.get(idx) {
                if arg_node.kind() == "identifier" {
                    let caller_name = arg_node.utf8_text(caller_src.as_bytes()).unwrap_or("");
                    if let Some(c) = caller_env.obj_concrete.get(caller_name) {
                        callee_env.obj_concrete.insert(name.clone(), c.clone());
                    }
                    if caller_env.obj_has_request.contains(caller_name) {
                        callee_env.obj_has_request.insert(name);
                    }
                } else if arg_node.kind() == "object_creation_expression" {
                    if let Some(ty_n) = arg_node.child_by_field_name("type") {
                        let cls =
                            simple_type_name(ty_n.utf8_text(caller_src.as_bytes()).unwrap_or(""));
                        if !cls.is_empty() {
                            callee_env.obj_concrete.insert(name, cls);
                        }
                    }
                }
            }
        }
        idx += 1;
    }
}

pub(super) fn bind_callee_params_simple(
    target: Node<'_>,
    callee_src: &str,
    args: &[AbstractValue],
    callee_env: &mut Env,
) {
    let Some(params) = target.child_by_field_name("parameters") else {
        return;
    };
    let mut pc = params.walk();
    let mut idx = 0usize;
    for ch in params.named_children(&mut pc) {
        if !matches!(ch.kind(), "formal_parameter" | "spread_parameter") {
            continue;
        }
        let ty = ch
            .child_by_field_name("type")
            .and_then(|n| n.utf8_text(callee_src.as_bytes()).ok())
            .map(simple_type_name)
            .unwrap_or_default();
        let name = ch
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(callee_src.as_bytes()).ok())
            .unwrap_or("")
            .to_owned();
        if !name.is_empty() {
            if !ty.is_empty() {
                callee_env.var_types.insert(name.clone(), ty);
            }
            if let Some(arg_val) = args.get(idx) {
                callee_env.vars.insert(name, arg_val.clone());
            }
        }
        idx += 1;
    }
}

pub(crate) fn parse_java_int(raw: &str) -> Option<i64> {
    let clean = raw.trim().trim_end_matches(['L', 'l']).replace('_', "");
    if let Some(hex) = clean
        .strip_prefix("0x")
        .or_else(|| clean.strip_prefix("0X"))
    {
        i64::from_str_radix(hex, 16).ok()
    } else if let Some(bin) = clean
        .strip_prefix("0b")
        .or_else(|| clean.strip_prefix("0B"))
    {
        i64::from_str_radix(bin, 2).ok()
    } else if clean.len() > 1 && clean.starts_with('0') {
        i64::from_str_radix(&clean[1..], 8).ok()
    } else {
        clean.parse::<i64>().ok()
    }
}

pub(super) fn parse_java_char(raw: &str) -> Option<char> {
    let inner = raw.strip_prefix('\'')?.strip_suffix('\'')?;
    let mut chars = inner.chars();
    match chars.next()? {
        '\\' => match chars.next()? {
            'n' => Some('\n'),
            'r' => Some('\r'),
            't' => Some('\t'),
            '\\' => Some('\\'),
            '\'' => Some('\''),
            '"' => Some('"'),
            '0' => Some('\0'),
            'u' | '1'..='7' => None,
            other => Some(other),
        },
        c => Some(c),
    }
}

pub(crate) fn parse_java_string(raw: &str) -> Option<String> {
    let inner = raw.strip_prefix('"')?.strip_suffix('"')?;
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some('"') => out.push('"'),
                Some('\'') => out.push('\''),
                Some('u' | '0'..='7') => return None,
                Some(other) => out.push(other),
                None => break,
            }
        } else {
            out.push(c);
        }
    }
    Some(out)
}
