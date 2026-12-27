//! Java-only rules of the abstract interpreter: constants of other classes and enums, helpers that
//! check or harden what they are given, command lists with a fixed program, and calls that look
//! like a sink but are not.

use super::*;
use crate::verifier::url_safety;

/// Calls whose result is as hardened as the object they are made on.
const HARDENED_PARTS: &[&str] = &[
    "newDocumentBuilder",
    "newSAXParser",
    "getXMLReader",
    "newTransformer",
    "newTemplates",
    "newTransformerHandler",
    "borrow",
    "obtain",
];
const MAX_CONSTANT_DEPTH: u8 = MAX_CALL_DEPTH + 4;
const MAX_CONSTANT_FIELDS: usize = 200;

/// What is known so far about the constants of a class.
#[derive(Default)]
pub(crate) struct ClassConstants {
    env: Env,
    known: HashMap<String, Option<AbstractValue>>,
    /// Members of the class body looked at.
    members: usize,
}

/// By where the class body starts and the call depth its constants were worked out at.
pub(crate) type ConstantCache = Arc<Mutex<HashMap<(usize, u8), ClassConstants>>>;

type Implementations = HashMap<String, Vec<String>>;

/// Which project classes extend or implement a type, by simple name.
pub(super) fn read_implementations(classes: &HashMap<String, PathBuf>) -> Implementations {
    let mut found: Implementations = HashMap::new();
    for (name, path) in classes {
        let small =
            std::fs::metadata(path).is_ok_and(|m| m.len() <= crate::verifier::MAX_SOURCE_BYTES);
        let Some(source) = small.then(|| std::fs::read_to_string(path).ok()).flatten() else {
            continue;
        };
        let Some(at) = source.find(&format!("class {name}")) else {
            continue;
        };
        let header = source[at..].split('{').next().unwrap_or("");
        let supers = header.replace("implements", ",").replace("extends", ",");
        for parent in supers.split(',').skip(1) {
            let parent = simple_type_name(parent);
            if !parent.is_empty() {
                found.entry(parent).or_default().push(name.clone());
            }
        }
    }
    for names in found.values_mut() {
        names.sort_unstable();
    }
    found
}

fn is_type_declaration(kind: &str) -> bool {
    matches!(
        kind,
        "class_declaration" | "interface_declaration" | "enum_declaration" | "record_declaration"
    )
}

pub(super) fn find_type<'t>(root: Node<'t>, source: &str, name: &str) -> Option<Node<'t>> {
    let mut stack = vec![root];
    while let Some(cur) = stack.pop() {
        if is_type_declaration(cur.kind())
            && cur
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(source.as_bytes()).ok())
                == Some(name)
        {
            return Some(cur);
        }
        if matches!(
            cur.kind(),
            "program" | "class_body" | "interface_body" | "enum_body" | "enum_body_declarations"
        ) || is_type_declaration(cur.kind())
        {
            stack.extend(cur.named_children(&mut cur.walk()));
        }
    }
    None
}

pub(super) fn enclosing_method(node: Node<'_>) -> Option<Node<'_>> {
    let mut cur = node.parent();
    while let Some(p) = cur {
        if matches!(p.kind(), "method_declaration" | "constructor_declaration") {
            return Some(p);
        }
        cur = p.parent();
    }
    None
}

/// Tells classes of one file apart, so equal calls in two classes are not mixed up.
pub(super) fn enclosing_class_key(node: Node<'_>) -> Option<String> {
    let mut class = node;
    while class.kind() != "class_declaration" {
        class = class.parent()?;
    }
    Some(format!("@{}", class.start_byte()))
}

/// The one method `name` with `args.len()` parameters declared directly in `class`,
/// disambiguating same-arity overloads using known argument values/types.
fn method_of_class<'a>(
    class: Node<'a>,
    source: &'a str,
    name: &str,
    args: &[AbstractValue],
    arg_types: &[Option<String>],
) -> Option<Node<'a>> {
    let body = class.child_by_field_name("body")?;
    let arity = args.len();
    let found = body
        .named_children(&mut body.walk())
        .filter(|m| {
            m.kind() == "method_declaration"
                && m.child_by_field_name("name")
                    .is_some_and(|n| &source[n.byte_range()] == name)
                && m.child_by_field_name("parameters").is_some_and(|p| {
                    p.named_children(&mut p.walk())
                        .filter(|c| matches!(c.kind(), "formal_parameter" | "spread_parameter"))
                        .count()
                        == arity
                })
        })
        .collect::<Vec<_>>();
    super::helpers::disambiguate_overload(found, source, args, arg_types)
}

/// The method an unqualified call reaches: its own class first, then the classes it extends in
/// this file, then the only one with that name.
pub(super) fn find_called_method<'a>(
    call: Node<'a>,
    root: Node<'a>,
    source: &'a str,
    name: &str,
    args: &[AbstractValue],
    arg_types: &[Option<String>],
) -> Option<Node<'a>> {
    let mut class = call;
    while class.kind() != "class_declaration" {
        let Some(parent) = class.parent() else {
            return super::helpers::find_method_in_tree_matching(
                root, source, name, args, arg_types,
            );
        };
        class = parent;
    }
    for _ in 0..4 {
        if let Some(found) = method_of_class(class, source, name, args, arg_types) {
            return Some(found);
        }
        let Some(base) = class
            .child_by_field_name("superclass")
            .and_then(|s| s.named_child(0))
            .and_then(|s| find_type(root, source, &simple_type_name(&source[s.byte_range()])))
        else {
            break;
        };
        class = base;
    }
    super::helpers::find_method_in_tree_matching(root, source, name, args, arg_types)
}

/// `name = …`, `name += …` or `name++` anywhere in the file besides its declaration.
pub(super) fn is_reassigned(source: &str, name: &str) -> bool {
    let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
    let writes = source
        .match_indices(name)
        .filter(|(at, _)| {
            let after = &source[at + name.len()..];
            if source[..*at].ends_with(word) || after.starts_with(word) {
                return false;
            }
            let after = after.trim_start();
            after.starts_with("++")
                || after.starts_with("--")
                || after.starts_with("+=")
                || (after.starts_with('=') && !after.starts_with("=="))
        })
        .count();
    writes > 1
}

/// `[a-z]+` for the first group of `^/f/([a-z]+)$`. None when the group holds other groups.
fn capture_group(pattern: &str, number: i64) -> Option<&str> {
    let mut seen = 0;
    let (mut escaped, mut in_class) = (false, false);
    let mut start = None;
    for (at, c) in pattern.char_indices() {
        if std::mem::take(&mut escaped) {
            continue;
        }
        match c {
            '\\' => escaped = true,
            '[' => in_class = true,
            ']' => in_class = false,
            '(' if !in_class => {
                if start.is_some() {
                    return None;
                }
                let rest = &pattern[at..];
                let looks_behind = rest.starts_with("(?<=") || rest.starts_with("(?<!");
                if !rest.starts_with("(?") || (rest.starts_with("(?<") && !looks_behind) {
                    seen += 1;
                    start = (seen == number).then_some(at + 1);
                }
            }
            ')' if !in_class => {
                if let Some(start) = start {
                    return Some(&pattern[start..at]);
                }
            }
            _ => {}
        }
    }
    None
}

impl<'a> MethodEvaluator<'a> {
    /// The value of `Type.NAME` when it is an enum constant or a `static final` field whose
    /// initializer is constant.
    pub(super) fn static_member_value(&self, owner: &str, field: &str) -> Option<AbstractValue> {
        if self.depth >= MAX_CONSTANT_DEPTH {
            return None;
        }
        let class_name = simple_type_name(owner);
        if let Some(found) = find_type(self.file_tree.root_node(), self.source, &class_name) {
            return self.constant_of(found, field);
        }
        let parsed = self.project.load_class(&class_name)?;
        let explicit = crate::verifier::frameworks::java::extract_type_package(owner);
        if imports_conflict_with_class(
            self.source,
            &class_name,
            explicit.as_deref(),
            &parsed.source,
        ) {
            return None;
        }
        let found = find_type(parsed.tree.root_node(), &parsed.source, &class_name)?;
        MethodEvaluator::of_class(&parsed, self.project, self.depth).constant_of(found, field)
    }

    fn constant_of(&self, owner: Node<'_>, field: &str) -> Option<AbstractValue> {
        let body = owner.child_by_field_name("body")?;
        if owner.kind() == "enum_declaration" {
            let names = body.named_children(&mut body.walk()).any(|c| {
                c.kind() == "enum_constant"
                    && c.child_by_field_name("name")
                        .and_then(|n| n.utf8_text(self.source.as_bytes()).ok())
                        == Some(field)
            });
            return names.then_some(AbstractValue::Clean);
        }
        self.class_constant(body, field)
    }

    /// Evaluates the `static final` fields of `body` in order, up to `wanted`. What was worked out
    /// is kept: large classes ask for the same constants in every method.
    pub(super) fn class_constant(&self, body: Node<'_>, wanted: &str) -> Option<AbstractValue> {
        let source = self.source;
        let text = |n: Node<'_>| source.get(n.byte_range()).unwrap_or("");
        let depth = self.depth.max(MAX_CALL_DEPTH) + 1;
        let key = (body.start_byte(), depth);
        // Taken out, not borrowed: working out a constant can ask for others of this class.
        let kept = self.constants.lock().ok().and_then(|mut c| c.remove(&key));
        let mut state = kept.unwrap_or_default();
        for member in body
            .named_children(&mut body.walk())
            .take(MAX_CONSTANT_FIELDS)
            .skip(state.members)
        {
            if state.known.contains_key(wanted) {
                break;
            }
            state.members += 1;
            let is_constant = match member.kind() {
                "constant_declaration" => true,
                "field_declaration" => {
                    has_modifier_token(member, source, &["static"])
                        && has_modifier_token(member, source, &["final"])
                }
                _ => false,
            };
            if !is_constant {
                continue;
            }
            for sub in member.named_children(&mut member.walk()) {
                let (Some(name), Some(value)) = (
                    sub.child_by_field_name("name"),
                    sub.child_by_field_name("value"),
                ) else {
                    continue;
                };
                let known = self.same_file(depth).eval_constant(value, &mut state.env);
                if let Some(known) = &known {
                    state.env.vars.insert(text(name).to_owned(), known.clone());
                }
                state.known.entry(text(name).to_owned()).or_insert(known);
            }
        }
        let found = state.known.get(wanted).cloned().flatten();
        if let Ok(mut constants) = self.constants.lock() {
            let other = constants.get(&key).map_or(0, |o| o.members);
            if state.members >= other {
                constants.insert(key, state);
            }
        }
        found
    }

    fn eval_constant(&mut self, value: Node<'_>, env: &mut Env) -> Option<AbstractValue> {
        // The node comes from this evaluator's own tree: find it again with the right lifetime.
        let own = self
            .file_tree
            .root_node()
            .descendant_for_byte_range(value.start_byte(), value.end_byte())?;
        let known = self.eval_expr(own, env);
        (known.is_always_safe() && !self.analysis.incomplete).then_some(known)
    }

    /// `private String table = "items"` that nothing in the file changes.
    pub(super) fn unchanged_private_field(&self, field: Node<'a>, name: &str) -> bool {
        has_modifier_token(field, self.source, &["private"]) && !is_reassigned(self.source, name)
    }

    /// A project interface called with constants: when every implementation returns a constant
    /// for them, so does the call.
    pub(super) fn invoke_implementations(
        &mut self,
        class_name: &str,
        explicit_pkg: Option<&str>,
        method: &str,
        args: &[AbstractValue],
    ) -> Option<AbstractValue> {
        if args.is_empty() || !args.iter().all(AbstractValue::is_always_safe) {
            return None;
        }
        let parsed = self.project.load_class(class_name)?;
        if imports_conflict_with_class(self.source, class_name, explicit_pkg, &parsed.source) {
            return None;
        }
        let declared =
            find_method_in_tree(parsed.tree.root_node(), &parsed.source, method, args.len())?;
        if declared.child_by_field_name("body").is_some() {
            return None;
        }
        let known = self.project.implementations();
        let mut pending: Vec<&String> = known.get(class_name)?.iter().collect();
        let mut seen: HashSet<&String> = HashSet::new();
        let mut joined: Option<AbstractValue> = None;
        while let Some(name) = pending.pop() {
            if !seen.insert(name) || seen.len() > 16 {
                continue;
            }
            pending.extend(known.get(name).into_iter().flatten());
            let class = self.project.load_class(name)?;
            let Some(target) =
                find_method_in_tree(class.tree.root_node(), &class.source, method, args.len())
            else {
                continue;
            };
            target.child_by_field_name("body")?;
            let mut callee_env = Env::default();
            bind_callee_params_simple(target, &class.source, args, &mut callee_env);
            let (analysis, value, _) =
                MethodEvaluator::of_class(&class, self.project, self.depth + 1)
                    .analyze_method(target, callee_env);
            let value = value.filter(|v| !analysis.incomplete && v.is_always_safe())?;
            joined = Some(joined.map_or(value.clone(), |j| j.join(&value)));
        }
        joined.filter(|_| seen.len() <= 16)
    }

    /// Untrusted data handed to an interface reaches the sinks of its few implementations.
    pub(super) fn reach_implementations(
        &mut self,
        class_name: &str,
        method: &str,
        args: &[AbstractValue],
    ) {
        if !args.iter().any(AbstractValue::is_any_tainted) {
            return;
        }
        let project = self.project;
        let Some(names) = project.implementations().get(class_name) else {
            return;
        };
        if names.len() > 4 {
            return;
        }
        let steps_before = self.steps;
        for name in names {
            self.invoke_project_method(name, None, method, args, &[], false, true);
        }
        self.steps = steps_before;
    }

    /// Bookkeeping for calls that change what is known about their receiver or arguments.
    pub(super) fn note_java_call(
        &mut self,
        node: Node<'a>,
        recv_class: Option<&str>,
        method: &str,
        args: &[AbstractValue],
        env: &mut Env,
    ) {
        let object = node.child_by_field_name("object");
        let var = object
            .filter(|o| o.kind() == "identifier")
            .map(|o| self.text(o));
        let arg_nodes = self.arg_nodes(node.child_by_field_name("arguments"));
        let always = self.branch_depth == 0 && self.in_loop_depth == 0;
        if let (Some(var), Some(class)) = (var, recv_class) {
            match (class, method) {
                ("ProcessBuilder", "command") if !args.is_empty() => {
                    let fixed = args.iter().all(AbstractValue::is_always_safe)
                        && self.lists_unused_after(node, &arg_nodes);
                    let value = if fixed {
                        AbstractValue::Clean
                    } else {
                        AbstractValue::Unknown
                    };
                    env.vars.insert(var.to_owned(), value);
                }
                ("ProcessBuilder", "environment" | "command") => {
                    env.vars.insert(var.to_owned(), AbstractValue::Unknown);
                }
                ("Cookie", "setValue" | "setPath" | "setDomain") => {
                    let value = args
                        .iter()
                        .fold(env.get_var(var), |known, arg| known.join(arg));
                    env.vars.insert(var.to_owned(), value);
                }
                ("Kryo", "setRegistrationRequired") => {
                    self.mark_hardened(var, always && args == [AbstractValue::ConstBool(true)]);
                }
                ("JSONDeserializer", "use") => {
                    let texts: Vec<&str> = arg_nodes.iter().map(|n| self.text(*n)).collect();
                    if always && fixes_root_class(&texts) {
                        self.mark_hardened(var, true);
                    }
                }
                ("SAXSource", "setXMLReader") => {
                    let safe = always
                        && arg_nodes
                            .first()
                            .is_some_and(|r| self.xxe_factories.is_safe(self.text(*r)));
                    let value = if safe {
                        env.get_var(var).with_sanitized(CWE_MASK_XXE)
                    } else {
                        AbstractValue::Tainted.join(&env.get_var(var))
                    };
                    env.vars.insert(var.to_owned(), value);
                }
                (
                    "TransformerFactory" | "SAXTransformerFactory" | "SchemaFactory" | "Validator",
                    "setAttribute" | "setFeature" | "setProperty",
                ) => {
                    let key = match args.first() {
                        Some(AbstractValue::ConstStr(k)) => k.clone(),
                        _ => arg_nodes
                            .first()
                            .map_or(String::new(), |n| self.text(*n).to_owned()),
                    };
                    self.xxe_factories
                        .apply_transformer_config(var, &key, args.get(1), always);
                }
                _ => {}
            }
        }
        if node
            .parent()
            .is_some_and(|p| p.kind() == "expression_statement")
        {
            self.note_public_host(method, &arg_nodes, env);
            self.apply_throwing_check(object, method, &arg_nodes, args, env);
        }
    }

    /// Tracks `setFeature`, `setAttribute` and `setProperty` on XML factories and readers. True when
    /// this call was one of them.
    pub(super) fn track_xml_config(
        &mut self,
        obj_txt: &str,
        recv_class: Option<&str>,
        mname: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
    ) -> bool {
        if matches!(mname, "setFeature" | "setAttribute" | "setProperty")
            && matches!(
                recv_class,
                Some(
                    "DocumentBuilderFactory"
                        | "SAXParserFactory"
                        | "XMLInputFactory"
                        | "WstxInputFactory"
                        | "SAXReader"
                        | "SAXBuilder"
                        | "XMLReader"
                        | "Digester"
                )
            )
        {
            let root = obj_txt.split(['.', '(']).next().unwrap_or(obj_txt).trim();
            let first_arg_raw = arg_list
                .and_then(|al| al.named_child(0))
                .map(|n| self.text(n))
                .unwrap_or("");
            let conditional = self.branch_depth > 0 || self.in_loop_depth > 0;
            let recv_class = match recv_class {
                Some("WstxInputFactory") => Some("XMLInputFactory"),
                other => other,
            };
            // Without `disallow-doctype-decl` these readers still fetch an external DTD.
            if matches!(
                recv_class,
                Some("SAXReader" | "SAXBuilder" | "XMLReader" | "Digester")
            ) && matches!(args.first(), Some(AbstractValue::ConstStr(k)) if !k.contains("disallow-doctype-decl"))
            {
                if let Some(AbstractValue::ConstStr(key)) = args.first() {
                    let off = !conditional && args.get(1) == Some(&AbstractValue::ConstBool(false));
                    self.xxe_factories.apply_reader_feature(root, key, off);
                }
                return true;
            }
            self.xxe_factories.apply_config(
                root,
                recv_class,
                mname,
                first_arg_raw,
                args,
                conditional,
            );
            return true;
        }
        false
    }

    /// `Kind.TOP.toString()` and `new StringBuilder(a).append(b).toString()`.
    pub(super) fn eval_java_text_call(
        &self,
        object: Option<Node<'a>>,
        method: &str,
        recv_val: &AbstractValue,
        args: &[AbstractValue],
    ) -> Option<AbstractValue> {
        let object = object?;
        let owner = self.text(object);
        // A UUID, a number or a hex digest has no special characters.
        if (owner == "UUID" && matches!(method, "fromString" | "nameUUIDFromBytes"))
            || (method == "hashCode" && args.is_empty())
            || (owner.ends_with("DigestUtils") && method.ends_with("Hex"))
            || (matches!(owner, "LocalDate" | "LocalDateTime" | "Instant") && method == "parse")
        {
            return Some(AbstractValue::Clean);
        }
        if owner == "Pattern" && method == "quote" && args.len() == 1 {
            return Some(args[0].with_sanitized(CWE_MASK_REGEX));
        }
        if self.text(object) == "SourceUnit"
            && method == "create"
            && args.len() > 1
            && !args[1].is_any_tainted()
        {
            return Some(AbstractValue::Unknown);
        }
        // A class-path file with a fixed name, and the path of a fixed file.
        if matches!(method, "getResource" | "getSystemResource")
            && matches!(args, [name] if name.is_always_safe())
        {
            return Some(AbstractValue::Clean);
        }
        if args.is_empty()
            && matches!(method, "toURI" | "toPath" | "getPath" | "getAbsolutePath")
            && *recv_val == AbstractValue::Clean
        {
            return Some(AbstractValue::Clean);
        }
        // UnboundID `Filter.createEqualityFilter(name, value)` escapes the value.
        if self.text(object) == "Filter"
            && method.starts_with("create")
            && [
                "Equality",
                "Presence",
                "Sub",
                "Greater",
                "Less",
                "Approximate",
                "Extensible",
            ]
            .iter()
            .any(|kind| method["create".len()..].starts_with(kind))
        {
            let all = args.iter().fold(AbstractValue::Clean, |a, b| a.join(b));
            return Some(all.with_sanitized(CWE_MASK_LDAPI));
        }
        if object.kind() == "field_access"
            && args.is_empty()
            && matches!(method, "toString" | "name")
        {
            let owner = self.text(object.child_by_field_name("object")?);
            let field = self.text(object.child_by_field_name("field")?);
            return self
                .static_member_value(owner, field)
                .map(|_| AbstractValue::Clean);
        }
        let text = self.text(object).trim_start_matches('(');
        if !text.starts_with("new StringBuilder(") && !text.starts_with("new StringBuffer(") {
            return None;
        }
        match (method, args) {
            ("append", [added]) => Some(eval_string_concat(recv_val, added)),
            ("toString", []) => Some(recv_val.clone()),
            _ => None,
        }
    }

    fn mark_hardened(&mut self, var: &str, hardened: bool) {
        self.xxe_factories.clear_var(var);
        if hardened {
            self.xxe_factories.mark_derived_safe(var.to_owned());
        }
    }

    pub(super) fn arg_nodes(&self, arg_list: Option<Node<'a>>) -> Vec<Node<'a>> {
        arg_list
            .map(|al| al.named_children(&mut al.walk()).collect())
            .unwrap_or_default()
    }

    /// No list passed to `call` is touched later: a ProcessBuilder keeps the list, not a copy.
    pub(super) fn lists_unused_after(&self, call: Node<'a>, args: &[Node<'a>]) -> bool {
        let Some(method) = enclosing_method(call) else {
            return false;
        };
        let rest = &self.source[call.end_byte()..method.end_byte()];
        args.iter().filter(|a| a.kind() == "identifier").all(|a| {
            let name = self.text(*a);
            !rest
                .split(|c: char| !(c.is_alphanumeric() || c == '_' || c == '$'))
                .any(|w| w == name)
        })
    }

    /// `validate(x);` where the method returns normally only for a checked `x`.
    fn apply_throwing_check(
        &mut self,
        object: Option<Node<'a>>,
        method: &str,
        arg_nodes: &[Node<'a>],
        args: &[AbstractValue],
        env: &mut Env,
    ) {
        if self.depth >= MAX_CALL_DEPTH
            || !arg_nodes
                .iter()
                .zip(args)
                .any(|(n, v)| n.kind() == "identifier" && !v.is_always_safe())
        {
            return;
        }
        let owner = object.map(|o| self.text(o)).filter(|o| *o != "this");
        let masks = match owner {
            Some(owner) if !owner.starts_with(|c: char| c.is_ascii_uppercase()) => None,
            Some(owner)
                if find_class_in_tree(self.file_tree.root_node(), self.source, owner).is_none() =>
            {
                self.project.load_class(owner).and_then(|parsed| {
                    if imports_conflict_with_class(self.source, owner, None, &parsed.source) {
                        return None;
                    }
                    MethodEvaluator::of_class(&parsed, self.project, self.depth + 1)
                        .checks_on_return(method, args)
                })
            }
            _ => self
                .same_file(self.depth + 1)
                .checks_on_return(method, args),
        };
        for (node, mask) in arg_nodes.iter().zip(masks.unwrap_or_default()) {
            if node.kind() != "identifier" {
                continue;
            }
            env.mark_checked(self.text(*node), mask.unwrap_or(0));
            if mask.is_none_or(|m| m & CWE_MASK_PATH != 0) {
                self.mark_inside(*node, mask.is_some(), env);
            }
        }
    }

    /// What each argument of `method` is known to be safe for once it returned without throwing.
    /// `None` for a file that stays in a folder nobody here knows.
    fn checks_on_return(
        mut self,
        method: &str,
        args: &[AbstractValue],
    ) -> Option<Vec<Option<u32>>> {
        let root = self.file_tree.root_node();
        let target = find_method_in_tree(root, self.source, method, args.len())?;
        let body = target.child_by_field_name("body")?;
        let text = self.text(body);
        if !is_non_overridable_method(target, self.source)
            || !text.contains("throw ")
            || text.contains("return")
        {
            return None;
        }
        // Only what is input here: `path.startsWith(folder)` needs a folder that isn't.
        let given: Vec<AbstractValue> = args
            .iter()
            .map(|arg| {
                if arg.is_any_tainted() {
                    AbstractValue::Tainted
                } else {
                    AbstractValue::Unknown
                }
            })
            .collect();
        let mut env = Env::default();
        bind_callee_params_simple(target, self.source, &given, &mut env);
        self.seed_constant_fields(target, &mut env);
        let ended = self.exec_stmt(body, &mut env);
        if self.analysis.incomplete || ended != FlowAction::Continue {
            return None;
        }
        let params = target.child_by_field_name("parameters")?;
        let masks = params
            .named_children(&mut params.walk())
            .filter(|p| matches!(p.kind(), "formal_parameter" | "spread_parameter"))
            .zip(&given)
            .map(|(p, given)| {
                let name = p.child_by_field_name("name").map_or("", |n| self.text(n));
                if assigns(body, self.source, name) {
                    return Some(0);
                }
                match env.get_var(name) {
                    AbstractValue::Sanitized(mask) | AbstractValue::SafeFor(mask) => Some(mask),
                    AbstractValue::Unknown if given.is_any_tainted() => None,
                    _ => Some(0),
                }
            })
            .collect();
        Some(masks)
    }

    /// The text whose every character a loop checks, throwing on anything but letters and digits:
    /// `for (int i = 0; i < s.length(); i++) { char c = s.charAt(i); if (!isLetter(c)) throw … }`.
    pub(super) fn text_with_checked_chars(&self, node: Node<'a>) -> Option<&'a str> {
        let field = |name| node.child_by_field_name(name).map(|n| self.compact(n));
        let mut body = node.child_by_field_name("body")?;
        let mut first = 0;
        let (text, ch) = if node.kind() == "enhanced_for_statement" {
            let value = self.text(node.child_by_field_name("value")?);
            let text = value.trim().strip_suffix(".toCharArray()")?;
            (text, self.text(node.child_by_field_name("name")?))
        } else {
            let index = field("init")?
                .strip_prefix("int")?
                .strip_suffix("=0;")?
                .to_owned();
            let update = field("update")?;
            if update != format!("{index}++") && update != format!("++{index}") {
                return None;
            }
            let condition = self.text(node.child_by_field_name("condition")?);
            let text = condition
                .split_once('<')?
                .1
                .trim()
                .strip_suffix(".length()")?;
            if self.compact(node.child_by_field_name("condition")?)
                != format!("{index}<{text}.length()")
            {
                return None;
            }
            let read = body.named_child(0)?;
            let declared = read.named_child(1)?;
            let name = self.text(declared.child_by_field_name("name")?);
            if self.compact(read) != format!("char{name}={text}.charAt({index});") {
                return None;
            }
            first = 1;
            (text, name)
        };
        let is_name = |s: &str| s.chars().all(|c| c.is_alphanumeric() || c == '_');
        if !is_name(text) {
            return None;
        }
        if body.kind() == "block" {
            body = body.named_child(first)?;
        }
        if body.kind() != "if_statement" || body.child_by_field_name("alternative").is_some() {
            return None;
        }
        let test = self.compact(body.child_by_field_name("condition")?);
        let checked = ["isLetterOrDigit", "isLetter", "isDigit", "isAlphabetic"]
            .iter()
            .any(|m| test == format!("(!Character.{m}({ch}))"));
        let mut then = body.child_by_field_name("consequence")?;
        if then.kind() == "block" {
            then = then.named_child(0)?;
        }
        (checked && then.kind() == "throw_statement").then_some(text)
    }

    fn compact(&self, node: Node<'a>) -> String {
        self.text(node)
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect()
    }

    /// `Matcher m = PATTERN.matcher(x)`: what `m.matches()` and `m.group()` are about.
    pub(super) fn note_matcher(&self, name: &str, value: Node<'a>, env: &mut Env) {
        if value.kind() != "method_invocation" {
            return;
        }
        let compact = self.compact(value);
        let Some((pattern, text)) = compact.split_once(".matcher(") else {
            return;
        };
        let Some(text) = text.strip_suffix(')') else {
            return;
        };
        if let Some(p) = url_safety::compiled_patterns(self.source).get(pattern) {
            env.pattern_results
                .insert(name.to_owned(), (text.to_owned(), p.clone()));
        }
    }

    /// `m.group(1)`: text that the pattern of `m`, or only its first group, lets through.
    pub(super) fn matched_group(
        &self,
        matcher: &str,
        args: &[AbstractValue],
        env: &Env,
    ) -> Option<AbstractValue> {
        if let Some(part) = env.matched_text(matcher) {
            return Some(part);
        }
        let (text, pattern) = env.pattern_results.get(matcher.trim())?;
        let number = args.first()?.as_const_int()?;
        let mask = url_safety::charset_mask(capture_group(pattern, number)?, true);
        (mask != 0).then(|| env.get_var(text).with_sanitized(mask))
    }

    /// The factory, parser, pool or reader `value` evaluates to is hardened.
    pub(super) fn is_hardened_value(&self, value: Node<'a>) -> bool {
        match value.kind() {
            "identifier" => self.xxe_factories.is_safe(self.text(value)),
            "parenthesized_expression" => value
                .named_child(0)
                .is_some_and(|inner| self.is_hardened_value(inner)),
            "method_invocation" => {
                let method = value
                    .child_by_field_name("name")
                    .map_or("", |n| self.text(n));
                let Some(object) = value.child_by_field_name("object") else {
                    return self.returns_hardened(method, self.file_tree.root_node());
                };
                if HARDENED_PARTS.contains(&method) && self.is_hardened_value(object) {
                    return true;
                }
                // `new KryoPool.Builder(this::safeKryo).build()`
                let text = self.text(value);
                if text.starts_with("new KryoPool") {
                    return text
                        .split_once("::")
                        .and_then(|(_, rest)| rest.split(')').next())
                        .is_some_and(|m| self.returns_hardened(m, self.file_tree.root_node()));
                }
                if self.text(object) == "this" {
                    return self.returns_hardened(method, self.file_tree.root_node());
                }
                method == "get" && self.thread_local_is_hardened(object)
            }
            _ => false,
        }
    }

    /// Built with `.polymorphicTypeValidator(v)` where `v` lists the types it lets through.
    fn has_type_validator(&self, mapper: Node<'a>) -> bool {
        let mut link = self.given_value(mapper);
        while link.kind() == "method_invocation" {
            if link.child_by_field_name("name").map(|n| self.text(n))
                == Some("polymorphicTypeValidator")
            {
                return self
                    .arg_nodes(link.child_by_field_name("arguments"))
                    .first()
                    .map(|v| self.text(self.given_value(*v)))
                    .is_some_and(|v| {
                        v.starts_with("BasicPolymorphicTypeValidator.builder()")
                            && !v.contains("Object.class")
                            && !v.contains("Serializable.class")
                            && !v.contains("\"\"")
                    });
            }
            let Some(object) = link.child_by_field_name("object") else {
                return false;
            };
            link = object;
        }
        false
    }

    /// A `final` parser that every constructor of the class assigns a hardened value.
    pub(super) fn seed_hardened_fields(&mut self, method: Node<'a>) {
        let Some(class) = method.parent().filter(|p| p.kind() == "class_body") else {
            return;
        };
        if method.kind() == "constructor_declaration" || self.depth >= MAX_CALL_DEPTH {
            return;
        }
        for field in class.named_children(&mut class.walk()) {
            let parser = field.child_by_field_name("type").is_some_and(|t| {
                matches!(
                    self.text(t),
                    "DocumentBuilder" | "DocumentBuilderFactory" | "SAXParser" | "XMLReader"
                )
            });
            if field.kind() != "field_declaration"
                || !parser
                || !has_modifier_token(field, self.source, &["final"])
            {
                continue;
            }
            for sub in field.named_children(&mut field.walk()) {
                let Some(name) = sub.child_by_field_name("name").map(|n| self.text(n)) else {
                    continue;
                };
                if sub.child_by_field_name("value").is_some()
                    || method
                        .child_by_field_name("parameters")
                        .is_some_and(|p| self.text(p).contains(name))
                    || !self.text(method).contains(name)
                {
                    continue;
                }
                let made: Vec<bool> = class
                    .named_children(&mut class.walk())
                    .filter(|c| c.kind() == "constructor_declaration")
                    .filter_map(|c| {
                        let depth = self.depth + 1;
                        self.same_file(depth)
                            .analyze_method(c, Env::default())
                            .0
                            .hardened_names
                            .get(name)
                            .copied()
                    })
                    .collect();
                if !made.is_empty() && made.iter().all(|safe| *safe) {
                    self.xxe_factories.mark_derived_safe(name.to_owned());
                }
            }
        }
    }

    /// Every `return` of the method gives back a hardened object.
    fn returns_hardened(&self, method: &str, scope: Node<'a>) -> bool {
        if self.depth >= MAX_CALL_DEPTH {
            return false;
        }
        let target = (0..3).find_map(|n| find_method_in_tree(scope, self.source, method, n));
        target.is_some_and(|target| {
            // `initialValue` of an anonymous class can't be overridden either.
            let fixed = is_non_overridable_method(target, self.source)
                || target
                    .parent()
                    .and_then(|b| b.parent())
                    .is_some_and(|p| p.kind() == "object_creation_expression");
            let (analysis, _, _) = self
                .same_file(self.depth + 1)
                .analyze_method(target, Env::default());
            fixed && !analysis.incomplete && analysis.returns_hardened == Some(true)
        })
    }

    /// `static final ThreadLocal<DocumentBuilder> B = new ThreadLocal<>() { initialValue() {…} }`.
    fn thread_local_is_hardened(&self, object: Node<'a>) -> bool {
        let name = self.text(object);
        let Some(class_body) = enclosing_class_body(object) else {
            return false;
        };
        class_body
            .named_children(&mut class_body.walk())
            .filter(|f| {
                f.kind() == "field_declaration" && has_modifier_token(*f, self.source, &["final"])
            })
            .flat_map(|f| f.named_children(&mut f.walk()).collect::<Vec<_>>())
            .filter(|d| d.child_by_field_name("name").map(|n| self.text(n)) == Some(name))
            .filter_map(|d| d.child_by_field_name("value"))
            .any(|v| {
                self.text(v).contains("ThreadLocal")
                    && has_class_body(v).is_some_and(|b| self.returns_hardened("initialValue", b))
            })
    }

    pub(super) fn note_returned(&mut self, value: Node<'a>) {
        let hardened = self.is_hardened_value(value);
        let before = self.analysis.returns_hardened.unwrap_or(true);
        self.analysis.returns_hardened = Some(before && hardened);
    }

    /// The value of a constructor call that depends on how its arguments were set up.
    pub(super) fn configured_ctor(
        &self,
        class: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
    ) -> Option<AbstractValue> {
        match class {
            // A capacity, not text.
            "StringBuilder" | "StringBuffer"
                if matches!(
                    args,
                    [AbstractValue::ConstInt(_) | AbstractValue::ConstChar(_)]
                ) =>
            {
                Some(AbstractValue::ConstStr(String::new()))
            }
            "SAXSource" if args.len() == 2 => {
                let reader = arg_list?.named_child(0)?;
                self.is_hardened_value(reader)
                    .then(|| args[1].with_sanitized(CWE_MASK_XXE))
            }
            "ProcessBuilder" if !args.is_empty() => {
                let call = arg_list?.parent()?;
                (args.iter().all(AbstractValue::is_always_safe)
                    && self.lists_unused_after(call, &self.arg_nodes(arg_list)))
                .then_some(AbstractValue::Clean)
            }
            // A cookie holds what it was given, encoded or not.
            "Cookie"
                if args.iter().any(AbstractValue::is_any_tainted)
                    && !args.iter().any(AbstractValue::is_unprotected) =>
            {
                Some(args.iter().fold(AbstractValue::Clean, |a, b| a.join(b)))
            }
            // Attribute names after the filter are not searched for.
            "SearchRequest" => {
                let nodes = self.arg_nodes(arg_list);
                let texts: Vec<&str> = nodes.iter().map(|n| self.text(*n)).collect();
                let searched = &args[..super::java_web::search_args(&texts).min(args.len())];
                let tainted = searched.iter().any(|v| v.is_tainted_for(CWE_MASK_LDAPI));
                Some(if tainted {
                    AbstractValue::Tainted
                } else {
                    AbstractValue::Unknown
                })
            }
            // `new SourceUnit(name, code, config, loader, errors)`: only the code runs.
            "SourceUnit" if args.len() == 5 && !args[1].is_any_tainted() => {
                Some(AbstractValue::Unknown)
            }
            // Apache Directory filter nodes escape their value.
            "EqualityNode" | "ApproximateNode" | "GreaterEqNode" | "LessEqNode"
            | "PresenceNode" => Some(
                args.iter()
                    .fold(AbstractValue::Clean, |a, b| a.join(b))
                    .with_sanitized(CWE_MASK_LDAPI),
            ),
            "URI" if args.len() > 1 && args.iter().all(AbstractValue::is_always_safe) => {
                Some(AbstractValue::Clean)
            }
            // Options can tell json-io to build maps only.
            "JsonReader" if args.len() == 2 => {
                let options = arg_list?.named_child(1)?;
                (self.text(options) != "null").then_some(AbstractValue::Unknown)
            }
            _ => None,
        }
    }

    /// The values in `Arrays.asList(…)` or `List.of(…)`.
    pub(super) fn listed_values(
        &mut self,
        node: Option<Node<'a>>,
        env: &mut Env,
    ) -> Option<Vec<AbstractValue>> {
        let node = node.filter(|n| n.kind() == "method_invocation")?;
        let callee = self.text(node).split('(').next()?;
        if !matches!(callee, "Arrays.asList" | "List.of") {
            return None;
        }
        Some(self.eval_arg_list(node.child_by_field_name("arguments"), env))
    }

    /// `Arrays.copyOf(known, n)` and `known.clone()`.
    pub(super) fn copied_array(
        &mut self,
        node: Node<'a>,
        env: &mut Env,
    ) -> Option<Vec<AbstractValue>> {
        if node.kind() != "method_invocation" {
            return None;
        }
        let compact = self.compact(node);
        let known = |name: &str, env: &Env| match env.lists.get(name) {
            Some(ListState::Known(items)) => Some(items.clone()),
            _ => None,
        };
        if let Some(name) = compact.strip_suffix(".clone()") {
            return known(name, env);
        }
        let (name, _) = compact.strip_prefix("Arrays.copyOf(")?.split_once(',')?;
        let mut items = known(name, env)?;
        let size = node.child_by_field_name("arguments")?.named_child(1)?;
        let size = usize::try_from(self.eval_expr(size, env).as_const_int()?).ok()?;
        (size <= MAX_LIST_SLOTS).then(|| {
            items.resize(size, AbstractValue::Clean);
            items
        })
    }

    /// Remembers whether the command built up in list `var` has a fixed program. Adding to the end
    /// of such a list only adds arguments.
    pub(super) fn note_command_list(&self, var: &str, method: &str, args: usize, env: &mut Env) {
        use crate::verifier::frameworks::is_fixed_program;
        let fixed = match env.lists.get(var) {
            Some(ListState::Known(items)) => is_fixed_program(items),
            _ => env.fixed_programs.contains(var) && keeps_first_items(method, args),
        };
        if fixed {
            env.fixed_programs.insert(var.to_owned());
        } else {
            env.fixed_programs.remove(var);
        }
    }

    /// `static String[] cmd(String a) { return new String[]{"/bin/cp", a}; }`
    pub(super) fn returns_fixed_command(&mut self, call: Node<'a>) -> bool {
        let count = self.arg_nodes(call.child_by_field_name("arguments")).len();
        let method = call
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        if call.child_by_field_name("object").is_some() {
            return false;
        }
        let root = self.file_tree.root_node();
        let Some(target) = find_method_in_tree(root, self.source, method, count)
            .filter(|t| is_non_overridable_method(*t, self.source))
        else {
            return false;
        };
        let items = target
            .child_by_field_name("body")
            .filter(|b| b.named_child_count() == 1)
            .and_then(|b| b.named_child(0))
            .filter(|r| r.kind() == "return_statement")
            .and_then(|r| r.named_child(0))
            .filter(|a| a.kind() == "array_creation_expression")
            .and_then(|a| a.child_by_field_name("value"));
        let mut env = Env::default();
        self.seed_constant_fields(target, &mut env);
        let items = self.arg_nodes(items);
        let values: Vec<AbstractValue> = items
            .into_iter()
            .map(|n| self.eval_expr(n, &mut env))
            .collect();
        crate::verifier::frameworks::is_fixed_program(&values)
    }

    /// Calls that only look like a sink, or whose arguments are known to be harmless. Returns true
    /// when there is nothing left to check.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn is_harmless_call(
        &mut self,
        line: u64,
        object: &str,
        recv_class: Option<&str>,
        method: &str,
        recv_val: &AbstractValue,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
    ) -> bool {
        let root = object.split(['.', '(']).next().unwrap_or(object).trim();
        let arg_nodes = self.arg_nodes(arg_list);
        match method {
            "start"
                if recv_class == Some("ProcessBuilder")
                    && object == root
                    && recv_val.is_always_safe() =>
            {
                self.record_safe(line, CWE_MASK_CMDI)
            }
            "getRequestDispatcher" if args.first().is_some_and(url_safety::is_inside_query) => {
                self.record_safe(line, CWE_MASK_PATH)
            }
            // `rest.postForObject(url, body, …)`: the body and the values for `{x}` do not choose
            // the host, unless the host itself is a `{x}`.
            "getForObject" | "getForEntity" | "postForObject" | "postForEntity"
            | "postForLocation" | "patchForObject" | "exchange" | "put" | "delete"
            | "headForHeaders" | "optionsForAllow"
                if matches!(
                    recv_class,
                    Some("RestTemplate" | "RestOperations" | "TestRestTemplate")
                ) && args.len() > 1 =>
            {
                let host_varies = matches!(&args[0], AbstractValue::ConstStr(url)
                    if url
                        .split_once("://")
                        .map_or(url.as_str(), |(_, rest)| rest)
                        .split('/')
                        .next()
                        .is_some_and(|host| host.contains('{')));
                !args[0].is_any_tainted() && !host_varies
            }
            "setEscapeModelStrings" => !arg_list
                .and_then(|a| a.parent())
                .is_some_and(|call| self.label_shows_free_text(call)),
            // `Location` in the answer to a new resource. Browsers only follow it with a 3xx status.
            "location" => !arg_list.is_some_and(|list| self.answers_with_redirect(list)),
            "parseExpression" => {
                let call = arg_list.and_then(|a| a.parent());
                args.len() == 1 && (self.runs_in_simple_context(call) || self.is_only_parsed(call))
            }
            // Fastjson builds the class named in the text only when the program turns that on. Old
            // versions that always do are reported with the dependencies.
            "parse" | "parseObject" if matches!(recv_class, Some("JSON" | "JSONObject")) => {
                !["SupportAutoType", "setAutoTypeSupport(true)"]
                    .iter()
                    .any(|switch| self.source.contains(switch))
            }
            // `authenticate(query, password)`: the password is compared, not searched for.
            "authenticate" if args.len() == 2 => !args[0].is_tainted_for(CWE_MASK_LDAPI),
            m if m.starts_with("read")
                && recv_class == Some("Kryo")
                && self.xxe_factories.is_safe(object) =>
            {
                self.record_safe(line, CWE_MASK_DESER)
            }
            "deserialize"
                if recv_class == Some("JSONDeserializer")
                    || object.contains("JSONDeserializer") =>
            {
                self.xxe_factories.is_safe(object)
                    || object.split(".use(").skip(1).any(|call| {
                        let call = call.trim_end().strip_suffix(')').unwrap_or(call);
                        fixes_root_class(&split_args(call))
                    })
            }
            // The mapper asks its own validator, which lists the allowed types.
            "enableDefaultTyping" => arg_list
                .and_then(|a| a.parent())
                .and_then(|call| call.child_by_field_name("object"))
                .is_some_and(|mapper| self.has_type_validator(mapper)),
            "newTransformer"
            | "newTemplates"
            | "transform"
            | "newTransformerHandler"
            | "newXMLFilter"
                if recv_class.is_some_and(|c| {
                    matches!(
                        c,
                        "TransformerFactory" | "SAXTransformerFactory" | "Transformer"
                    )
                }) =>
            {
                self.check_transform(line, root, method, &arg_nodes, args);
                false
            }
            _ => (object.is_empty() || object == "this") && self.declares_method(method),
        }
    }

    fn answers_with_redirect(&self, node: Node<'a>) -> bool {
        let method = enclosing_method(node).map_or(self.source, |m| self.text(m));
        let text = method.to_ascii_uppercase().replace("NOT_FOUND", "");
        ["FOUND", "SEE_OTHER", "SEEOTHER", "MOVED", "REDIRECT", "(30"]
            .iter()
            .any(|status| text.contains(status))
    }

    fn record_safe(&mut self, line: u64, mask: u32) -> bool {
        self.record_sink_args(line, mask, &[AbstractValue::Sanitized(mask)]);
        true
    }

    /// XSLT engines parse the source they are given; without one, `newTransformer()` parses nothing.
    fn check_transform(
        &mut self,
        line: u64,
        factory: &str,
        method: &str,
        nodes: &[Node<'a>],
        args: &[AbstractValue],
    ) {
        if method != "transform"
            && args.first().is_some_and(AbstractValue::is_any_tainted)
            && !self.xxe_factories.is_secure_processing(factory)
        {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-74",
                rule_id: "otto.verifier.java.xslt-injection",
                message: crate::verifier::frameworks::java::XSLT_MSG,
            });
        }
        let is_tree = nodes
            .first()
            .is_some_and(|n| self.text(*n).contains("DOMSource"));
        let hardened = self
            .xxe_factories
            .is_safe_transformer(factory, method != "transform");
        let source = match args.first() {
            Some(source) if !is_tree && !hardened => source.clone(),
            _ => AbstractValue::Sanitized(CWE_MASK_XXE),
        };
        self.record_sink_args(line, CWE_MASK_XXE, std::slice::from_ref(&source));
        if source.is_tainted_for(CWE_MASK_XXE) {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-611",
                rule_id: "otto.verifier.java.transformer-xxe",
                message:
                    "Untrusted XML reaches an XSLT transformer that resolves external entities.",
            });
        }
    }

    /// A method of this file, not one of a framework base class.
    fn declares_method(&self, name: &str) -> bool {
        self.source.match_indices(name).any(|(at, _)| {
            let end = at + name.len();
            self.source[end..].trim_start().starts_with('(')
                && self
                    .file_tree
                    .root_node()
                    .descendant_for_byte_range(at, end)
                    .is_some_and(|n| {
                        n.kind() == "identifier"
                            && n.parent().is_some_and(|p| {
                                p.kind() == "method_declaration"
                                    && p.child_by_field_name("name") == Some(n)
                            })
                    })
        })
    }

    /// `new ModelAndView(new RedirectView(url));` thrown away, or a view stored in the model, never
    /// redirects.
    pub(super) fn is_unused_view(&self, arg_list: Option<Node<'a>>) -> bool {
        let Some(view) = arg_list.and_then(|al| al.parent()) else {
            return false;
        };
        let dropped = |n: Node<'a>| {
            n.parent()
                .is_some_and(|p| p.kind() == "expression_statement")
        };
        if dropped(view) {
            return true;
        }
        let Some(holder) = view.parent().filter(|p| p.kind() == "argument_list") else {
            return false;
        };
        let Some(call) = holder.parent().filter(|c| {
            c.child_by_field_name("type").map(|t| self.text(t)) == Some("ModelAndView")
        }) else {
            return false;
        };
        dropped(call) || holder.named_child(0) != Some(view)
    }

    /// `File f = new File(x);` of which only `f.getName()` is used opens nothing.
    pub(super) fn is_only_named(&self, arg_list: Option<Node<'a>>) -> bool {
        let Some(declared) = arg_list
            .and_then(|al| al.parent())
            .and_then(|file| file.parent())
            .filter(|d| d.kind() == "variable_declarator")
        else {
            return false;
        };
        let (Some(name), Some(method)) = (
            declared.child_by_field_name("name").map(|n| self.text(n)),
            enclosing_method(declared),
        ) else {
            return false;
        };
        let rest = &self.source[declared.end_byte()..method.end_byte()];
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        let mut uses = rest.match_indices(name).filter(|(at, _)| {
            !rest[..*at].ends_with(word) && !rest[at + name.len()..].starts_with(word)
        });
        let mut used = false;
        uses.all(|(at, _)| {
            used = true;
            rest[at + name.len()..].starts_with(".getName()")
        }) && used
    }

    /// `new FileOutputStream(in.getFD())` opens no path.
    pub(super) fn is_file_descriptor(&self, arg_list: Option<Node<'a>>) -> bool {
        matches!(self.arg_nodes(arg_list)[..], [only]
            if only.kind() == "method_invocation"
                && only.child_by_field_name("name").map(|n| self.text(n)) == Some("getFD"))
    }

    /// `((SpelExpression) parser.parseExpression(x)).getAST()` reads the parts and runs nothing.
    fn is_only_parsed(&self, call: Option<Node<'a>>) -> bool {
        let Some(mut value) = call else {
            return false;
        };
        while let Some(parent) = value
            .parent()
            .filter(|p| matches!(p.kind(), "cast_expression" | "parenthesized_expression"))
        {
            value = parent;
        }
        value.parent().is_some_and(|read| {
            read.child_by_field_name("object") == Some(value)
                && matches!(
                    read.child_by_field_name("name").map(|n| self.text(n)),
                    Some("getAST" | "getExpressionString" | "toStringAST")
                )
        }) && !self.source.contains("ExpressionState")
    }

    /// `Expression e = parser.parseExpression(x)` where `e` only runs in a
    /// `SimpleEvaluationContext`, which cannot reach types, constructors or beans.
    fn runs_in_simple_context(&self, call: Option<Node<'a>>) -> bool {
        let Some(declared) = call
            .and_then(|c| c.parent())
            .filter(|d| d.kind() == "variable_declarator")
        else {
            return false;
        };
        let (Some(name), Some(method)) = (
            declared.child_by_field_name("name").map(|n| self.text(n)),
            enclosing_method(declared),
        ) else {
            return false;
        };
        let mut runs = 0;
        let mut stack = vec![method];
        while let Some(cur) = stack.pop() {
            stack.extend(cur.named_children(&mut cur.walk()));
            if cur.kind() != "identifier"
                || self.text(cur) != name
                || cur.start_byte() < declared.end_byte()
            {
                continue;
            }
            let limited = cur.parent().is_some_and(|run| {
                run.child_by_field_name("object") == Some(cur)
                    && matches!(
                        run.child_by_field_name("name").map(|n| self.text(n)),
                        Some("getValue" | "setValue" | "getValueType")
                    )
                    && self
                        .arg_nodes(run.child_by_field_name("arguments"))
                        .first()
                        .is_some_and(|context| {
                            context.kind() == "identifier"
                                && self.source.contains(&format!(
                                    "SimpleEvaluationContext {} =",
                                    self.text(*context)
                                ))
                                && !self.source.contains(&format!(
                                    "StandardEvaluationContext {}",
                                    self.text(*context)
                                ))
                                && !self.source.contains(&format!(
                                    " EvaluationContext {}",
                                    self.text(*context)
                                ))
                        })
            });
            if !limited {
                return false;
            }
            runs += 1;
        }
        runs > 0
    }

    /// Looks for sinks in a lambda or in the methods of an anonymous class, with what is known
    /// about the variables they capture. Nothing they do changes the state outside.
    pub(super) fn run_callback(&mut self, callback: Node<'a>, env: &Env) {
        if !self.reports || self.in_callback {
            return;
        }
        self.in_callback = true;
        let branch = self.branch_depth;
        self.branch_depth = branch.saturating_add(1);
        if callback.kind() == "lambda_expression" {
            if let Some(body) = callback.child_by_field_name("body") {
                let mut inner = env.clone();
                // `pool.run(kryo -> …)` lends what `pool.borrow()` would return.
                let lends_checked = callback
                    .parent()
                    .and_then(|list| list.parent())
                    .filter(|call| {
                        call.child_by_field_name("name").map(|n| self.text(n)) == Some("run")
                    })
                    .and_then(|call| call.child_by_field_name("object"))
                    .is_some_and(|pool| {
                        pool.kind() == "identifier"
                            && env.var_types.get(self.text(pool)).map(String::as_str)
                                == Some("KryoPool")
                            && self.is_hardened_value(pool)
                    });
                let given = if self.maps_untrusted_items(callback, env) {
                    AbstractValue::Tainted
                } else {
                    AbstractValue::Unknown
                };
                if let Some(params) = callback.child_by_field_name("parameters") {
                    self.hide_parameters(params, &given, &mut inner);
                    if lends_checked && params.kind() == "identifier" {
                        let name = self.text(params);
                        inner.var_types.insert(name.to_owned(), "Kryo".to_owned());
                        self.mark_hardened(name, true);
                    }
                }
                if body.kind() == "block" {
                    self.exec_stmt(body, &mut inner);
                } else {
                    self.eval_expr(body, &mut inner);
                }
            }
        } else {
            for method in callback.named_children(&mut callback.walk()) {
                let Some(body) = method.child_by_field_name("body") else {
                    continue;
                };
                let mut inner = env.clone();
                if let Some(params) = method.child_by_field_name("parameters") {
                    self.hide_parameters(params, &AbstractValue::Unknown, &mut inner);
                }
                self.exec_stmt(body, &mut inner);
            }
        }
        self.branch_depth = branch;
        self.in_callback = false;
    }

    fn hide_parameters(&mut self, params: Node<'a>, given: &AbstractValue, env: &mut Env) {
        let names: Vec<Node<'a>> = if params.kind() == "identifier" {
            vec![params]
        } else {
            params
                .named_children(&mut params.walk())
                .filter_map(|p| match p.kind() {
                    "identifier" => Some(p),
                    _ => p.child_by_field_name("name"),
                })
                .collect()
        };
        for name in names {
            let name = self.text(name);
            env.lists.remove(name);
            env.maps.remove(name);
            env.builders.remove(name);
            env.var_types.remove(name);
            env.obj_concrete.remove(name);
            env.forget_checks(name);
            self.mark_hardened(name, false);
            env.vars.insert(name.to_owned(), given.clone());
        }
    }

    /// `items.forEach(x -> …)` or `Arrays.stream(items).map(x -> …)` where `items` is untrusted.
    fn maps_untrusted_items(&self, lambda: Node<'a>, env: &Env) -> bool {
        let call = lambda.parent().and_then(|list| list.parent());
        let Some(call) = call.filter(|c| {
            matches!(
                c.child_by_field_name("name").map(|n| self.text(n)),
                Some(
                    "forEach"
                        | "map"
                        | "filter"
                        | "flatMap"
                        | "ifPresent"
                        | "anyMatch"
                        | "peek"
                        | "forEachOrdered"
                        | "mapToObj"
                )
            )
        }) else {
            return false;
        };
        let mut from = call;
        while let Some(object) = from
            .child_by_field_name("object")
            .filter(|o| o.kind() == "method_invocation")
        {
            from = object;
        }
        let root = from.child_by_field_name("object");
        let is_untrusted =
            |n: Node<'a>| n.kind() == "identifier" && env.get_var(self.text(n)).is_unprotected();
        if root.is_some_and(is_untrusted) {
            return true;
        }
        let wraps = root.is_some_and(|r| {
            matches!(
                self.text(r),
                "Arrays" | "Stream" | "List" | "Set" | "Optional"
            )
        });
        wraps
            && from != call
            && self
                .arg_nodes(from.child_by_field_name("arguments"))
                .into_iter()
                .any(|arg| {
                    is_untrusted(arg)
                        || (arg.kind() == "method_invocation"
                            && arg.child_by_field_name("object").is_some_and(is_untrusted))
                })
    }

    /// What a lookup returns comes from the map. The key only chooses which entry.
    pub(super) fn looked_up(
        &self,
        object: Option<Node<'a>>,
        class: Option<&str>,
        method: &str,
        recv_val: &AbstractValue,
        args: &[AbstractValue],
    ) -> Option<AbstractValue> {
        let is_map = class.is_some_and(|c| c.ends_with("Map") || c == "Properties");
        if !is_map || !matches!(method, "get" | "getOrDefault") || recv_val.is_any_tainted() {
            return None;
        }
        let entries = self.given_value(object?);
        let is_fixed = matches!(
            entries.child_by_field_name("object").map(|o| self.text(o)),
            Some("Map" | "ImmutableMap")
        ) && entries.child_by_field_name("name").map(|n| self.text(n)) == Some("of")
            && self
                .arg_nodes(entries.child_by_field_name("arguments"))
                .into_iter()
                .all(|a| a.kind().ends_with("_literal"));
        let found = if is_fixed {
            AbstractValue::Clean
        } else {
            AbstractValue::Unknown
        };
        Some(match args {
            [_, other] => found.join(other),
            _ => found,
        })
    }

    /// `users.findByName(x)` returns what is stored, not `x`.
    pub(super) fn is_stored_data_lookup(object: &str, class: Option<&str>, method: &str) -> bool {
        const STORES: &[&str] = &[
            "Repository",
            "Repo",
            "Dao",
            "DAO",
            "Mapper",
            "Store",
            "Service",
            "Cache",
            "EntityManager",
        ];
        const READS: &[&str] = &[
            "find", "get", "load", "fetch", "query", "select", "lookup", "search", "count",
            "exists", "list", "save", "delete",
        ];
        let name = object.rsplit('.').next().unwrap_or(object);
        let is_store = |text: &str| {
            let is_text_mapper = ["object", "json", "xml", "yaml", "csv"]
                .iter()
                .any(|kind| text.to_ascii_lowercase().starts_with(kind));
            !is_text_mapper
                && STORES
                    .iter()
                    .any(|s| text.ends_with(s) || text.eq_ignore_ascii_case(s))
        };
        (class.is_some_and(is_store) || is_store(name))
            && READS.iter().any(|read| {
                method.strip_prefix(read).is_some_and(|rest| {
                    rest.is_empty() || rest.starts_with(|c: char| c.is_ascii_uppercase())
                })
            })
    }

    /// `UriComponentsBuilder` and JAX-RS `UriBuilder` as the text they build, so a fixed host
    /// stays fixed whatever is added to the path or the query.
    pub(super) fn built_uri(
        &self,
        object: Option<Node<'a>>,
        method: &str,
        recv_val: &AbstractValue,
        args: &[AbstractValue],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        let object = object?;
        let mut root = object;
        while let Some(inner) = root.child_by_field_name("object") {
            root = inner;
        }
        let name = self.text(root);
        let class = env.var_types.get(name).map_or(name, String::as_str);
        if !matches!(class, "UriComponentsBuilder" | "UriBuilder") {
            return None;
        }
        let added = |mark: &str| {
            let text = args.iter().fold(AbstractValue::Clean, |a, b| a.join(b));
            let start = eval_binary("+", recv_val, &AbstractValue::ConstStr(mark.to_owned()));
            eval_binary("+", &start, &text)
        };
        match method {
            "fromHttpUrl" | "fromUriString" | "fromUri" => args.first().cloned(),
            "queryParam" | "queryParams" | "replaceQueryParam" | "query" | "replaceQuery"
            | "fragment" => Some(added("?")),
            "path" | "pathSegment" | "replacePath" => Some(added("/")),
            "build" | "encode" | "toUriString" | "toUri"
                if args.iter().all(|a| !a.is_any_tainted()) =>
            {
                Some(recv_val.clone())
            }
            _ => {
                // `builder.host(x);` changes the builder itself.
                let tainted = args.iter().any(AbstractValue::is_any_tainted);
                if tainted && object.kind() == "identifier" {
                    env.vars.insert(name.to_owned(), AbstractValue::Tainted);
                }
                tainted.then_some(AbstractValue::Tainted)
            }
        }
    }

    /// Another class may replace this method. A class of the project that nothing in it extends
    /// runs as written.
    pub(super) fn may_be_overridden(&self, method: Node<'_>, source: &str) -> bool {
        if is_non_overridable_method(method, source) {
            return false;
        }
        let class = method.parent().and_then(|body| body.parent());
        let Some(name) = class
            .filter(|c| c.kind() == "class_declaration")
            .filter(|c| !has_modifier_token(*c, source, &["abstract"]))
            .and_then(|c| c.child_by_field_name("name"))
            .map(|n| &source[n.byte_range()])
        else {
            return true;
        };
        !self.project.classes.contains_key(name)
            || self.project.implementations().contains_key(name)
    }

    /// Built only from fields of this class and fixed text, so no caller chooses it.
    pub(super) fn is_set_by_server(&self, expr: Node<'a>, depth: u8) -> bool {
        if depth > 6 {
            return false;
        }
        match expr.kind() {
            "string_literal" | "this" => true,
            "identifier" => {
                let name = self.text(expr);
                if name.starts_with(|c: char| c.is_ascii_uppercase()) {
                    return true;
                }
                if let Some(value) = self.nearest_value(expr) {
                    return self.is_set_by_server(value, depth + 1);
                }
                let Some(method) = enclosing_method(expr) else {
                    return false;
                };
                let declares = |node: Node<'a>, kinds: &[&str]| {
                    let mut stack = vec![node];
                    while let Some(cur) = stack.pop() {
                        if kinds.contains(&cur.kind())
                            && cur.child_by_field_name("name").map(|n| self.text(n)) == Some(name)
                        {
                            return true;
                        }
                        stack.extend(cur.named_children(&mut cur.walk()));
                    }
                    false
                };
                let hidden = declares(
                    method,
                    &[
                        "formal_parameter",
                        "variable_declarator",
                        "resource",
                        "catch_formal_parameter",
                    ],
                );
                !hidden
                    && method.parent().is_some_and(|class| {
                        class
                            .named_children(&mut class.walk())
                            .filter(|f| f.kind() == "field_declaration")
                            .any(|f| declares(f, &["variable_declarator"]))
                    })
            }
            "field_access" => expr
                .child_by_field_name("object")
                .is_some_and(|o| self.is_set_by_server(o, depth + 1)),
            "method_invocation" => {
                let name = expr
                    .child_by_field_name("name")
                    .map_or(String::new(), |n| self.text(n).to_ascii_lowercase());
                // `getFileRoot()`: a method of this class that is given nothing by the client.
                let own = !["request", "param", "header", "user"]
                    .iter()
                    .any(|w| name.contains(w));
                expr.child_by_field_name("object")
                    .map_or(own, |o| self.is_set_by_server(o, depth + 1))
                    && self
                        .arg_nodes(expr.child_by_field_name("arguments"))
                        .into_iter()
                        .all(|a| self.is_set_by_server(a, depth + 1))
            }
            _ => false,
        }
    }

    /// Types a framework parses before the handler runs, and enums: their text is not free.
    pub(super) fn is_plain_value_type(&self, ty: &str) -> bool {
        if matches!(
            ty,
            "UUID"
                | "BigDecimal"
                | "BigInteger"
                | "LocalDate"
                | "LocalDateTime"
                | "LocalTime"
                | "ZonedDateTime"
                | "OffsetDateTime"
                | "Instant"
                | "Duration"
        ) {
            return true;
        }
        if !ty.starts_with(|c: char| c.is_ascii_uppercase()) {
            return false;
        }
        if let Some(found) = find_type(self.file_tree.root_node(), self.source, ty) {
            return found.kind() == "enum_declaration";
        }
        self.project.load_class(ty).is_some_and(|file| {
            !imports_conflict_with_class(self.source, ty, None, &file.source)
                && find_type(file.tree.root_node(), &file.source, ty)
                    .is_some_and(|found| found.kind() == "enum_declaration")
        })
    }

    /// `new File(x).getName()` only reads the text.
    pub(super) fn is_name_lookup(&self, arg_list: Option<Node<'a>>) -> bool {
        arg_list
            .and_then(|al| al.parent())
            .and_then(|file| {
                let call = file.parent()?;
                (call.child_by_field_name("object") == Some(file))
                    .then(|| call.child_by_field_name("name"))?
            })
            .is_some_and(|name| self.text(name) == "getName")
    }

    /// `null` in a list of allowed hosts is harmless when the host was also checked for null.
    pub(super) fn is_checked_null(&self, item: Node<'a>, call: Node<'a>, value: &str) -> bool {
        if item.kind() != "null_literal" {
            return false;
        }
        let mut cond = call;
        while let Some(p) = cond.parent().filter(|p| {
            p.kind() == "parenthesized_expression"
                || (p.kind() == "binary_expression"
                    && p.child_by_field_name("operator").map(|o| self.text(o)) == Some("&&"))
        }) {
            cond = p;
        }
        let compact = self.compact(cond);
        let value = value.trim();
        compact.contains(&format!("({value}!=null&&"))
            || compact.starts_with(&format!("{value}!=null&&"))
            || compact.contains(&format!("&&{value}!=null"))
    }
}

/// Calls on a list that leave the items already in it where they are.
pub(super) fn keeps_first_items(method: &str, args: usize) -> bool {
    matches!(
        (method, args),
        ("add" | "addAll" | "addLast", 1)
            | ("size" | "isEmpty" | "toString", 0)
            | ("get" | "contains", 1)
    )
}

/// Arguments of Flexjson's `use` that decide the class of the whole document: a `null` path with a
/// concrete class, or an object factory for a `null` path.
fn fixes_root_class(args: &[&str]) -> bool {
    match args {
        ["null", class] => class.ends_with(".class") && *class != "Object.class",
        [factory, paths @ ..] => factory.contains("ObjectFactory(") && paths.contains(&"null"),
        [] => false,
    }
}

/// Splits `a, f(b, c), d` at the outer commas, ending at the first unmatched `)`.
fn split_args(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let (mut depth, mut from) = (0i32, 0usize);
    for (at, c) in text.char_indices() {
        match c {
            '(' => depth += 1,
            ')' if depth == 0 => {
                out.push(text[from..at].trim());
                return out;
            }
            ')' => depth -= 1,
            ',' if depth == 0 => {
                out.push(text[from..at].trim());
                from = at + 1;
            }
            _ => {}
        }
    }
    out.push(text[from..].trim());
    out
}

fn assigns(root: Node<'_>, source: &str, name: &str) -> bool {
    let mut stack = vec![root];
    while let Some(cur) = stack.pop() {
        let target = match cur.kind() {
            "assignment_expression" => cur.child_by_field_name("left"),
            "update_expression" => cur.named_child(0),
            _ => None,
        };
        if target.is_some_and(|t| source.get(t.byte_range()) == Some(name)) {
            return true;
        }
        stack.extend(cur.named_children(&mut cur.walk()));
    }
    false
}
