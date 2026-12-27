//! Paths in Java: what keeps a file inside the folder it was meant for.

use super::*;
use crate::verifier::url_safety::{self, NO_PARENT_STEP, ONE_SEGMENT};

/// What a name is safe for after its path was found to lie in the folder.
pub(super) const INSIDE: u32 = CWE_MASK_PATH | NO_PARENT_STEP;

/// Calls that give the same file back, written differently.
const SAME_FILE: &[&str] = &[
    "normalize",
    "toAbsolutePath",
    "toRealPath",
    "toPath",
    "toFile",
    "toString",
    "getCanonicalFile",
    "getCanonicalPath",
    "getAbsoluteFile",
    "getAbsolutePath",
];

fn marks(value: &AbstractValue) -> u32 {
    match value {
        AbstractValue::Sanitized(m) | AbstractValue::SafeFor(m) => *m,
        _ => 0,
    }
}

/// One path segment that may be `..`: safe as the last part of a path, not before another one.
fn may_be_parent(value: &AbstractValue) -> bool {
    let mask = marks(value);
    mask & ONE_SEGMENT != 0 && mask & NO_PARENT_STEP == 0 && mask & CWE_MASK_CMDI == 0
}

/// A folder whose place is not known here, but which no request chose.
fn is_unknown_folder(value: &AbstractValue) -> bool {
    matches!(
        value,
        AbstractValue::Unknown | AbstractValue::Clean | AbstractValue::SafeFor(_)
    )
}

/// `StringSubstitutor.replace("/users/${name}", values)`: the text before the first `${` stays.
fn filled_template(template: &str, values: &AbstractValue) -> AbstractValue {
    let Some((start, rest)) = template.split_once("${") else {
        return AbstractValue::ConstStr(template.to_owned());
    };
    let end = rest.split_once('}').map_or("", |(_, end)| end);
    let start = AbstractValue::ConstStr(start.to_owned());
    let filled = eval_binary("+", &start, values);
    eval_binary("+", &filled, &AbstractValue::ConstStr(end.to_owned()))
}

/// `createTempFile` refuses a prefix or suffix with separators in it; only the folder counts.
fn temp_file(class: &str, method: &str, args: &[AbstractValue]) -> Option<AbstractValue> {
    let folder = match (class, method, args.len()) {
        ("File", "createTempFile", 2) => None,
        ("File", "createTempFile", 3) => Some(2),
        ("Files", "createTempFile", 3..) | ("Files", "createTempDirectory", 2..) => Some(0),
        ("Files", "createTempFile" | "createTempDirectory", _) => None,
        _ => return None,
    };
    let names = args
        .iter()
        .enumerate()
        .filter(|(at, _)| Some(*at) != folder)
        .fold(AbstractValue::Clean, |all, (_, name)| all.join(name))
        .with_sanitized(INSIDE);
    Some(match folder {
        Some(at) => args[at].join(&names),
        None => names,
    })
}

/// `new File(folder, name)` keeps what the checks of its parts proved.
pub(super) fn opened_file(args: &[AbstractValue]) -> Option<AbstractValue> {
    let (name, folder) = args.split_last()?;
    if !args.iter().any(AbstractValue::is_any_tainted)
        || folder
            .iter()
            .any(|f| f.is_tainted_for(CWE_MASK_PATH) || (f.is_any_tainted() && may_be_parent(f)))
    {
        return None;
    }
    if !folder.is_empty() && marks(name) & ONE_SEGMENT != 0 {
        return Some(name.with_sanitized(CWE_MASK_PATH));
    }
    (!name.is_tainted_for(CWE_MASK_PATH))
        .then(|| args.iter().fold(AbstractValue::Clean, |all, a| all.join(a)))
}

/// Library calls that cut a path down to the name or the extension of the file.
fn name_part(class: &str, method: &str) -> u32 {
    match (class, method) {
        ("FilenameUtils", "getBaseName")
        | ("Files", "getNameWithoutExtension")
        | ("Filenames", "toSimpleFileName") => ONE_SEGMENT,
        // What follows the last dot holds no dot.
        ("FilenameUtils", "getExtension")
        | ("Files", "getFileExtension")
        | ("StringUtils", "getFilenameExtension") => ONE_SEGMENT | INSIDE,
        _ => 0,
    }
}

/// `name` after some of its text was replaced by `with`.
fn replaced(name: &AbstractValue, with: &str) -> Option<AbstractValue> {
    let mask = marks(name);
    let is_one_name = name.is_any_tainted() && mask & ONE_SEGMENT != 0;
    if !is_one_name || mask & CWE_MASK_CMDI != 0 {
        return None;
    }
    if with.contains(['/', '\\']) {
        return Some(AbstractValue::Tainted);
    }
    // Taking text out can bring two dots together.
    let apart = !with.is_empty() && !with.contains(['.', '$']);
    let kept = ONE_SEGMENT | CWE_MASK_PATH | if apart { NO_PARENT_STEP } else { 0 };
    Some(AbstractValue::Sanitized(mask & kept))
}

/// Classes of libraries whose objects stand for something that is already open.
const HANDLES: &[&str] = &[
    "Connection",
    "Context",
    "Engine",
    "Manager",
    "Module",
    "Registry",
    "Repository",
    "Service",
];

impl<'a> MethodEvaluator<'a> {
    /// `new File(repository.getDirectory(), "objects")`: a fixed file of an object somebody opened
    /// before. The name that chose the object was a path there, not here.
    pub(super) fn is_fixed_file_of_handle(
        &self,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) -> bool {
        let nodes = self.arg_nodes(arg_list);
        let ([folder, _], [_, name]) = (nodes.as_slice(), args) else {
            return false;
        };
        let is_getter = self
            .arg_nodes(folder.child_by_field_name("arguments"))
            .is_empty();
        let object = folder
            .child_by_field_name("object")
            .filter(|_| folder.kind() == "method_invocation" && is_getter && name.is_always_safe());
        object
            .and_then(|object| self.resolve_receiver_class(object, env))
            .is_some_and(|class| {
                HANDLES.iter().any(|kind| class.ends_with(kind))
                    && self.project.load_class(&class).is_none()
            })
    }

    /// Calls that build a file name or path from parts that cannot leave the folder.
    pub(super) fn eval_path_call(
        &self,
        call: Node<'a>,
        recv_class: Option<&str>,
        method: &str,
        recv: &AbstractValue,
        args: &[AbstractValue],
    ) -> Option<AbstractValue> {
        let is_path = matches!(recv_class, None | Some("Path" | "var"));
        let object = call.child_by_field_name("object")?;
        if let Some(value) = self.eval_declared_call(object, recv_class, method, recv, args) {
            return Some(value);
        }
        let owner = self.text(object);
        let class = owner.rsplit('.').next().unwrap_or(owner);
        if let ("StringSubstitutor", "replace", [AbstractValue::ConstStr(template), values]) =
            (class, method, args)
        {
            return Some(filled_template(template, values));
        }
        if let Some(file) = temp_file(class, method, args) {
            return Some(file);
        }
        let part = name_part(class, method);
        if let (true, [path]) = (part != 0, args) {
            return Some(url_safety::without_origin(path.clone()).with_sanitized(part));
        }
        match (method, args) {
            // The folder the name was put in.
            ("getParent" | "getParentFile", [])
                if marks(recv) & ONE_SEGMENT != 0 && marks(recv) & CWE_MASK_PATH != 0 =>
            {
                Some(AbstractValue::Unknown)
            }
            ("resolve", [_]) if is_path && recv.is_any_tainted() && may_be_parent(recv) => {
                Some(AbstractValue::Tainted)
            }
            ("resolve" | "resolveSibling", [name])
                if is_path
                    && marks(name) & ONE_SEGMENT != 0
                    && !recv.is_tainted_for(CWE_MASK_PATH) =>
            {
                Some(name.with_sanitized(CWE_MASK_PATH))
            }
            ("matcher", [text]) if text.is_any_tainted() && marks(text) & ONE_SEGMENT != 0 => {
                Some(text.clone())
            }
            ("replaceAll" | "replaceFirst", [with]) => {
                self.replaced_matches(object, method, recv, &with.as_const_str()?)
            }
            ("replaceAll" | "replaceFirst" | "replace", [_, with]) => {
                // Text nobody knows may hold a separator.
                replaced(recv, with.as_const_str().as_deref().unwrap_or("/"))
            }
            ("substring", [_]) if self.starts_at_last_dot(call, owner) => {
                Some(recv.with_sanitized(NO_PARENT_STEP))
            }
            _ => None,
        }
    }

    /// Calls whose declaration tells what they return.
    fn eval_declared_call(
        &self,
        object: Node<'a>,
        class: Option<&str>,
        method: &str,
        recv: &AbstractValue,
        args: &[AbstractValue],
    ) -> Option<AbstractValue> {
        if method == "getString" && class == Some("ResultSet") && self.reads_metadata(object) {
            return Some(AbstractValue::Unknown);
        }
        if args.is_empty() && recv.is_any_tainted() && method.starts_with("get") {
            return self
                .declares_number(class?, method)
                .then_some(AbstractValue::Clean);
        }
        self.eval_nested_class_call(object, method, args)
    }

    /// `ResultSet rs = metadata.getTables(…)`: names of tables and columns. No user types them in.
    fn reads_metadata(&self, rows: Node<'a>) -> bool {
        const READS: &[&str] = &[
            "getCatalogs",
            "getColumns",
            "getExportedKeys",
            "getImportedKeys",
            "getIndexInfo",
            "getPrimaryKeys",
            "getSchemas",
            "getTableTypes",
            "getTables",
        ];
        rows.kind() == "identifier"
            && self
                .nearest_value(rows)
                .or_else(|| self.resource_value(rows))
                .and_then(|read| read.child_by_field_name("name"))
                .is_some_and(|name| READS.contains(&self.text(name)))
    }

    /// `open()` for `x` in `try (Reader x = open()) { … x … }`.
    pub(super) fn resource_value(&self, usage: Node<'a>) -> Option<Node<'a>> {
        let name = self.text(usage);
        let mut cur = usage;
        while cur.kind() != "method_declaration" {
            cur = cur.parent()?;
            if cur.kind() != "try_with_resources_statement" {
                continue;
            }
            let opened = self
                .arg_nodes(cur.child_by_field_name("resources"))
                .into_iter()
                .find(|r| r.child_by_field_name("name").map(|n| self.text(n)) == Some(name));
            if let Some(opened) = opened {
                return opened.child_by_field_name("value");
            }
        }
        None
    }

    /// `long getId();` in the project class `class`.
    fn declares_number(&self, class: &str, method: &str) -> bool {
        self.project.load_class(class).is_some_and(|file| {
            !imports_conflict_with_class(self.source, class, None, &file.source)
                && find_method_in_tree(file.tree.root_node(), &file.source, method, 0)
                    .and_then(|m| m.child_by_field_name("type"))
                    .is_some_and(|ty| is_numeric_type(&file.source[ty.byte_range()]))
        })
    }

    /// `Routes.Users.show(name)`: a method of a class that lies inside the class of another file.
    fn eval_nested_class_call(
        &self,
        object: Node<'a>,
        method: &str,
        args: &[AbstractValue],
    ) -> Option<AbstractValue> {
        if object.kind() != "field_access"
            || self.depth >= MAX_CALL_DEPTH
            || !args.iter().any(AbstractValue::is_any_tainted)
        {
            return None;
        }
        let outer = self.text(object.child_by_field_name("object")?);
        let inner = self.text(object.child_by_field_name("field")?);
        let is_class = |name: &str| name.starts_with(|c: char| c.is_ascii_uppercase());
        if !is_class(outer) || !is_class(inner) {
            return None;
        }
        let file = self.project.load_class(outer)?;
        if imports_conflict_with_class(self.source, outer, None, &file.source) {
            return None;
        }
        let class = find_class_in_tree(file.tree.root_node(), &file.source, inner)?;
        let target = find_method_in_tree(class, &file.source, method, args.len())?;
        target.child_by_field_name("body")?;
        let mut callee_env = Env::default();
        bind_callee_params_simple(target, &file.source, args, &mut callee_env);
        let (analysis, value, _) = MethodEvaluator::of_class(&file, self.project, self.depth + 1)
            .analyze_method(target, callee_env);
        value.filter(|_| !analysis.incomplete)
    }

    /// `UNSAFE.matcher(x).replaceAll("_")` with `UNSAFE` compiled from `[^a-z0-9]` in this file.
    fn replaced_matches(
        &self,
        matcher: Node<'a>,
        method: &str,
        text: &AbstractValue,
        with: &str,
    ) -> Option<AbstractValue> {
        let is_matcher = matcher
            .child_by_field_name("name")
            .is_some_and(|n| self.text(n) == "matcher");
        if !is_matcher {
            return None;
        }
        let pattern = self.text(matcher.child_by_field_name("object")?);
        let kept = url_safety::compiled_patterns(self.source)
            .get(pattern)
            .filter(|_| method == "replaceAll")
            .map_or(0, |p| url_safety::kept_only_mask(p, with));
        if kept != 0 {
            return Some(text.with_sanitized(kept));
        }
        replaced(text, with)
    }

    /// `name.substring(name.lastIndexOf('.'))`, also with `+ 1` or the index in a variable.
    fn starts_at_last_dot(&self, call: Node<'a>, name: &str) -> bool {
        let args = self.arg_nodes(call.child_by_field_name("arguments"));
        let Some(mut from) = args.first().copied() else {
            return false;
        };
        if from.kind() == "binary_expression" {
            let after = from.child_by_field_name("right").map(|n| self.text(n));
            let Some(left) = from
                .child_by_field_name("left")
                .filter(|_| after == Some("1"))
            else {
                return false;
            };
            from = left;
        }
        if from.kind() == "identifier" {
            let Some(index) = self.nearest_value(from) else {
                return false;
            };
            from = index;
        }
        let index = self.text(from);
        ["'.'", "\".\""]
            .iter()
            .any(|dot| index == format!("{name}.lastIndexOf({dot})"))
    }

    /// `dir + "/" + name` is a file in `dir` when `name` holds no separator. `name + "/x"` is more
    /// than one name.
    pub(super) fn joined_name(
        &self,
        concat: Node<'a>,
        left: &AbstractValue,
        right: &AbstractValue,
        joined: AbstractValue,
    ) -> AbstractValue {
        if joined.is_any_tainted()
            && !left.is_tainted_for(CWE_MASK_SQLI)
            && self.is_quoted_name(concat)
        {
            return joined.with_sanitized(CWE_MASK_SQLI);
        }
        let side = |field: &str| concat.child_by_field_name(field);
        let is_separator = |node: Node<'a>| {
            let text = self.text(node);
            text.ends_with("separator") || text.ends_with("separatorChar")
        };
        if may_be_parent(left) && left.is_any_tainted() {
            let splits = side("right").is_some_and(is_separator)
                || right
                    .as_const_str()
                    .is_some_and(|s| s.contains(['/', '\\']));
            return match joined {
                AbstractValue::Sanitized(m) if splits => match m & !(ONE_SEGMENT | CWE_MASK_PATH) {
                    0 => AbstractValue::Tainted,
                    rest => AbstractValue::Sanitized(rest),
                },
                other => other,
            };
        }
        if marks(right) & ONE_SEGMENT == 0 || !right.is_any_tainted() || left.is_any_tainted() {
            return joined;
        }
        let Some(before) = side("left") else {
            return joined;
        };
        let last = before.child_by_field_name("right").unwrap_or(before);
        let is_folder = match left.as_const_str() {
            Some(text) => text.starts_with('/') && text.ends_with('/'),
            None => is_separator(last) || self.text(last).ends_with("/\""),
        };
        if is_folder && self.is_plain_path(before) {
            joined.with_sanitized(ONE_SEGMENT | CWE_MASK_PATH)
        } else {
            joined
        }
    }

    /// The string literals in `a + "b" + c + "d"`, the last one first.
    fn literals_in(&self, parts: Node<'a>) -> Vec<&'a str> {
        let mut found = Vec::new();
        let mut next = Some(parts);
        while let Some(cur) = next {
            next = cur
                .child_by_field_name("left")
                .filter(|_| cur.kind() == "binary_expression");
            let part = match next {
                Some(_) => cur.child_by_field_name("right").unwrap_or(cur),
                None => cur,
            };
            if part.kind() == "string_literal" {
                found.push(self.text(part));
            }
        }
        found
    }

    /// No text in `parts` belongs to markup, a query or an address, which hold slashes too.
    fn is_plain_path(&self, parts: Node<'a>) -> bool {
        self.literals_in(parts)
            .iter()
            .all(|text| !text.contains(['<', '\'', ' ', ':', '?']))
    }

    /// `"DROP TABLE \"" + name.replace("\"", "\"\"")`: doubled quotes cannot end the name.
    fn is_quoted_name(&self, concat: Node<'a>) -> bool {
        let (Some(before), Some(name)) = (
            concat.child_by_field_name("left"),
            concat.child_by_field_name("right"),
        ) else {
            return false;
        };
        if name.kind() != "method_invocation"
            || name.child_by_field_name("name").map(|n| self.text(n)) != Some("replace")
        {
            return false;
        }
        let args = self.arg_nodes(name.child_by_field_name("arguments"));
        let texts: Vec<&str> = args.iter().map(|a| self.text(*a)).collect();
        let quote = match texts.as_slice() {
            [r#""\"""#, r#""\"\"""#] => "\\\"",
            ["\"`\"", "\"``\""] => "`",
            _ => return false,
        };
        // The text ends in a quote that opens a name.
        let literals = self.literals_in(before);
        let quotes: usize = literals.iter().map(|l| l.matches(quote).count()).sum();
        quotes % 2 == 1
            && before
                .child_by_field_name("right")
                .or(Some(before))
                .and_then(|last| self.text(last).strip_suffix('"'))
                .is_some_and(|text| text.ends_with(quote))
    }

    /// The file variables that name the same file as `path`, and the variables it was named by:
    /// `folder.resolve(name).normalize()`, `new File(folder, name + ".txt")`.
    fn path_sources(&self, path: Node<'a>) -> (Vec<&'a str>, Vec<&'a str>) {
        let mut files = Vec::new();
        let mut names = Vec::new();
        let mut next = Some(path);
        for _ in 0..12 {
            let Some(cur) = next else { break };
            next = match cur.kind() {
                "parenthesized_expression" => cur.named_child(0),
                "identifier" => {
                    let name = self.text(cur);
                    let between = self.source.get(cur.end_byte()..path.start_byte());
                    if between.is_some_and(|code| code.contains(&format!("{name} = "))) {
                        break;
                    }
                    files.push(name);
                    self.nearest_value(cur)
                }
                "method_invocation" => {
                    let method = cur.child_by_field_name("name").map_or("", |n| self.text(n));
                    let object = cur.child_by_field_name("object");
                    let owner = object.map_or("", |o| self.text(o));
                    let args = self.arg_nodes(cur.child_by_field_name("arguments"));
                    let joins = matches!((owner, method), ("Paths", "get") | ("Path", "of"));
                    match args.as_slice() {
                        [] if SAME_FILE.contains(&method) => object,
                        [name] if method == "resolve" && !owner.contains(".resolve(") => {
                            names.extend(self.file_name(*name));
                            None
                        }
                        [_, name] if joins => {
                            names.extend(self.file_name(*name));
                            None
                        }
                        _ => None,
                    }
                }
                "object_creation_expression" => {
                    let is_file = cur
                        .child_by_field_name("type")
                        .is_some_and(|t| self.text(t) == "File");
                    let args = self.arg_nodes(cur.child_by_field_name("arguments"));
                    if let (true, [_, name]) = (is_file, args.as_slice()) {
                        names.extend(self.file_name(*name));
                    }
                    None
                }
                _ => None,
            };
        }
        (files, names)
    }

    /// `name` in `name` and `name + ".txt"`.
    fn file_name(&self, mut expr: Node<'a>) -> Option<&'a str> {
        while expr.kind() == "binary_expression" {
            if expr.child_by_field_name("right")?.kind() != "string_literal" {
                return None;
            }
            expr = expr.child_by_field_name("left")?;
        }
        let name = self.text(expr);
        let is_variable =
            expr.kind() == "identifier" && !name.starts_with(|c: char| c.is_ascii_uppercase());
        is_variable.then_some(name)
    }

    /// `path` was found inside a folder. When the place of that folder is not `known`, the file is
    /// not reported, but nothing is proven about it either.
    pub(super) fn mark_inside(&self, path: Node<'a>, known: bool, env: &mut Env) {
        let (files, names) = self.path_sources(path);
        for file in files {
            if known {
                env.mark_checked(file, INSIDE);
            } else if env.get_var(file).is_any_tainted() {
                env.vars.insert(file.to_owned(), AbstractValue::Unknown);
            }
        }
        for name in names {
            env.mark_checked(name, INSIDE);
        }
    }

    /// `dir.getParent().equals(root)` with a normalized `dir`: it lies directly in the folder.
    pub(super) fn note_checked_parent(&mut self, a: Node<'a>, b: Node<'a>, env: &mut Env) {
        for (parent, root) in [(a, b), (b, a)] {
            let is_parent = parent.kind() == "method_invocation"
                && parent.child_by_field_name("name").map(|n| self.text(n)) == Some("getParent");
            let Some(dir) = parent
                .child_by_field_name("object")
                .filter(|o| is_parent && o.kind() == "identifier")
            else {
                continue;
            };
            if !env.normalized_vars.contains(self.text(dir)) {
                continue;
            }
            if self.is_set_by_server(root, 0) {
                self.mark_inside(dir, true, env);
            } else if is_unknown_folder(&self.eval_expr(root, env)) {
                self.mark_inside(dir, false, env);
            }
        }
    }

    /// `p.startsWith(folder)` with a folder the caller chose, or one read from the settings: `p`
    /// stays in it. That is not reported, and it proves nothing about the folder.
    pub(super) fn note_folder_of_caller(
        &mut self,
        path: Node<'a>,
        folder: Option<Node<'a>>,
        is_path: bool,
        env: &mut Env,
    ) {
        // A path compares whole names. Text needs a separator behind the folder.
        let Some(folder) = folder.filter(|f| is_path || self.ends_in_separator(*f)) else {
            return;
        };
        let is_normalized = self.is_canonical_path_expr(path, env)
            || (path.kind() == "identifier" && env.normalized_vars.contains(self.text(path)));
        if is_normalized
            && (is_unknown_folder(&self.eval_expr(folder, env)) || self.is_folder_of_server(folder))
        {
            self.mark_inside(path, false, env);
        }
    }

    /// `dir.toPath().normalize()` with `File dir = Settings.folder(NAME)`. The value may come from
    /// a table, but no request chose it.
    fn is_folder_of_server(&self, mut folder: Node<'a>) -> bool {
        loop {
            let next = match folder.kind() {
                "binary_expression" => folder.child_by_field_name("left"),
                "method_invocation" => folder.child_by_field_name("object"),
                "identifier" => return self.is_chosen_by_server(folder, 0),
                _ => return false,
            };
            let Some(next) = next else {
                return false;
            };
            folder = next;
        }
    }

    /// Every value of the local variable or expression comes from fixed text and from calls that
    /// are not about a request.
    fn is_chosen_by_server(&self, expr: Node<'a>, depth: u8) -> bool {
        const ASKS_CLIENT: &[&str] = &["body", "cookie", "header", "input", "param", "request"];
        let is_constant = |text: &str| text.starts_with(|c: char| c.is_ascii_uppercase());
        if depth > 4 {
            return false;
        }
        match expr.kind() {
            "string_literal" => true,
            "field_access" => is_constant(self.text(expr)),
            "identifier" if is_constant(self.text(expr)) => true,
            "identifier" => {
                let values = self.local_values(expr);
                !values.is_empty()
                    && values
                        .into_iter()
                        .all(|value| self.is_chosen_by_server(value, depth + 1))
            }
            "method_invocation" => {
                let name = expr
                    .child_by_field_name("name")
                    .map_or(String::new(), |n| self.text(n).to_ascii_lowercase());
                !ASKS_CLIENT.iter().any(|word| name.contains(word))
                    && expr
                        .child_by_field_name("object")
                        .is_some_and(|o| self.is_chosen_by_server(o, depth + 1))
                    && self
                        .arg_nodes(expr.child_by_field_name("arguments"))
                        .into_iter()
                        .all(|a| self.is_chosen_by_server(a, depth + 1))
            }
            "object_creation_expression" => self
                .arg_nodes(expr.child_by_field_name("arguments"))
                .into_iter()
                .all(|a| self.is_chosen_by_server(a, depth + 1)),
            _ => false,
        }
    }

    /// Everything the method gives the local variable `usage`. Empty for a parameter.
    fn local_values(&self, usage: Node<'a>) -> Vec<Node<'a>> {
        let name = self.text(usage);
        let mut values = Vec::new();
        let mut is_local = false;
        let mut stack: Vec<Node<'a>> = java_rules::enclosing_method(usage).into_iter().collect();
        while let Some(cur) = stack.pop() {
            stack.extend(cur.named_children(&mut cur.walk()));
            let (target, value) = match cur.kind() {
                "variable_declarator" => ("name", "value"),
                "assignment_expression" => ("left", "right"),
                _ => continue,
            };
            if cur.child_by_field_name(target).map(|n| self.text(n)) == Some(name) {
                is_local |= target == "name";
                values.extend(cur.child_by_field_name(value));
            }
        }
        if !is_local {
            values.clear();
        }
        values
    }

    /// `dir.getCanonicalPath() + File.separator`, also in a variable.
    fn ends_in_separator(&self, folder: Node<'a>) -> bool {
        let folder = match folder.kind() {
            "identifier" => self.nearest_value(folder).unwrap_or(folder),
            _ => folder,
        };
        folder.kind() == "binary_expression"
            && folder.child_by_field_name("right").is_some_and(|last| {
                let text = self.text(last);
                text.ends_with("separator") || text.ends_with("separatorChar") || text == "\"/\""
            })
    }

    /// `File f = new File(dir, name)` where the first thing done with `f` is to find out where it
    /// really lies. What is done with it after that check is looked at on its own.
    pub(super) fn is_checked_next(&self, arg_list: Option<Node<'a>>) -> bool {
        let Some(made) = arg_list.and_then(|al| al.parent()) else {
            return false;
        };
        // `Path p = new File(dir, name).toPath().normalize();`
        let mut value = made;
        let mut last_call = "";
        while let Some(call) = value.parent() {
            if call.kind() != "method_invocation"
                || call.child_by_field_name("object") != Some(value)
            {
                break;
            }
            last_call = call
                .child_by_field_name("name")
                .map_or("", |n| self.text(n));
            value = call;
        }
        let is_resolved = matches!(
            last_call,
            "normalize" | "toRealPath" | "getCanonicalFile" | "getCanonicalPath"
        );
        let Some(declared) = value
            .parent()
            .filter(|d| d.kind() == "variable_declarator" && (value == made || is_resolved))
        else {
            return false;
        };
        let (Some(name), Some(method)) = (
            declared.child_by_field_name("name").map(|n| self.text(n)),
            java_rules::enclosing_method(declared),
        ) else {
            return false;
        };
        if self.leaves_when_outside(declared, name, is_resolved) {
            return true;
        }
        if value != made {
            return false;
        }
        let rest = &self.source[declared.end_byte()..method.end_byte()];
        let word = |c: char| c.is_alphanumeric() || c == '_' || c == '$';
        let first = rest
            .match_indices(name)
            .map(|(at, _)| (&rest[..at], &rest[at + name.len()..]))
            .find(|(before, after)| !before.ends_with(word) && !after.starts_with(word));
        first.is_some_and(|(_, after)| {
            after.contains(".startsWith(")
                && [
                    ".getCanonicalPath()",
                    ".getCanonicalFile()",
                    ".toPath().normalize()",
                    ".toPath().toAbsolutePath().normalize()",
                    ".toPath().toRealPath(",
                ]
                .iter()
                .any(|call| after.starts_with(call))
        })
    }

    /// The statement after `declared` throws or returns when `file` does not lie in a folder.
    fn leaves_when_outside(&self, declared: Node<'a>, file: &str, is_resolved: bool) -> bool {
        let mut next = declared.parent().and_then(|d| d.next_named_sibling());
        while let Some(comment) = next.filter(|n| n.kind().ends_with("comment")) {
            next = comment.next_named_sibling();
        }
        let Some(check) = next.filter(|n| n.kind() == "if_statement") else {
            return false;
        };
        let leaves = check
            .child_by_field_name("consequence")
            .is_some_and(|then| {
                let then = self.text(then);
                then.contains("throw ") || then.contains("return")
            });
        if !leaves {
            return false;
        }
        let mut parts: Vec<Node<'a>> = check.child_by_field_name("condition").into_iter().collect();
        while let Some(part) = parts.pop() {
            let operator = part
                .child_by_field_name("operator")
                .map_or("", |o| self.text(o));
            match (part.kind(), operator) {
                ("parenthesized_expression", _) => parts.extend(part.named_child(0)),
                ("binary_expression", "||") => {
                    parts.extend(part.child_by_field_name("left"));
                    parts.extend(part.child_by_field_name("right"));
                }
                ("unary_expression", "!") => {
                    let mut asked = part.child_by_field_name("operand");
                    while let Some(inner) = asked.filter(|n| n.kind() == "parenthesized_expression")
                    {
                        asked = inner.named_child(0);
                    }
                    if asked.is_some_and(|call| self.asks_if_inside(call, file, is_resolved)) {
                        return true;
                    }
                }
                _ => {}
            }
        }
        false
    }

    /// `Files2.isInside(dir, file)`, and `file.startsWith(dir)` when `file` is resolved.
    fn asks_if_inside(&self, call: Node<'a>, file: &str, is_resolved: bool) -> bool {
        let (Some(name), "method_invocation") = (call.child_by_field_name("name"), call.kind())
        else {
            return false;
        };
        let name = self.text(name);
        if url_safety::is_inside_check(name) {
            return self
                .arg_nodes(call.child_by_field_name("arguments"))
                .into_iter()
                .any(|arg| self.text(arg) == file);
        }
        name == "startsWith"
            && is_resolved
            && call
                .child_by_field_name("object")
                .and_then(|o| self.text(o).strip_prefix(file))
                .is_some_and(|rest| matches!(rest, "" | ".toPath()"))
    }

    /// The result of a call nobody read. Masks never survive it (`unescape(escapeHtml(x))`), input
    /// does, and without input the result is unknown.
    pub(super) fn unread_call(
        &self,
        object: Option<Node<'a>>,
        method: &str,
        recv: &AbstractValue,
        args: &[AbstractValue],
    ) -> AbstractValue {
        if recv.is_unprotected() {
            return AbstractValue::Tainted;
        }
        if !is_guess(recv) && !args.iter().any(carries_input) {
            return AbstractValue::Unknown;
        }
        let keeps_text = matches!(
            method,
            "matcher"
                | "append"
                | "concat"
                | "format"
                | "formatted"
                | "resolve"
                | "readValue"
                | "parse"
                | "encode"
                | "decode"
                | "encodeToString"
                | "map"
                | "apply"
        );
        // Another class decides what `provider.find(input)` or `getProvider().find(input)` returns.
        let another = !keeps_text
            && object.is_some_and(|o| match o.kind() {
                "identifier" => self.text(o).starts_with(|c: char| c.is_lowercase()),
                "method_invocation"
                | "field_access"
                | "parenthesized_expression"
                | "cast_expression" => self.text(o) != "this",
                _ => false,
            });
        let result = if another || is_guess(recv) {
            AbstractValue::Sanitized(GUESSED)
        } else {
            AbstractValue::Tainted
        };
        // `clean(name)` gives a name for a name, unless it decodes it or puts text together.
        let lower = method.to_ascii_lowercase();
        let one_name = !recv.is_any_tainted()
            && !keeps_text
            && !["decode", "decrypt", "unescape", "replace", "join", "read"]
                .iter()
                .any(|w| lower.contains(w))
            && args
                .iter()
                .filter(|a| carries_input(a))
                .all(|a| marks(a) & ONE_SEGMENT != 0);
        if one_name {
            result.with_sanitized(ONE_SEGMENT)
        } else {
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::java_rules_tests::{check, check_body, check_in, project};

    #[test]
    fn a_fixed_file_of_an_open_object_is_no_new_path() {
        check(
            r#"
class A {
  void a(HttpServletRequest req) throws IOException {
    Repository repo = open(req.getParameter("r"));
    new File(repo.getDirectory(), "objects").list(); //-22
    new File(repo.getDirectory(), req.getParameter("f")).delete(); //+22
    new File(req.getParameter("d"), "objects").delete(); //+22
  }
  private static Repository open(String name) { return new Repository(name); }
}
"#,
        );
    }

    #[test]
    fn same_arity_overloaded_fixed_origin_helper_and_getter_service_call_do_not_fp_redirect() {
        let (_dir, index) = project(&[
            (
                "UrlUtil.java",
                r#"package com.psp.common;
public class UrlUtil {
  public static final String DEFAULT_PROVIDER = "psp";
  public static String resolveRouter() { return System.getenv("GW"); }
  public static String generateRouterRedirectUrl(String provider, int brandId, String domain, String platform) {
    return resolveRouter() + "/" + provider + "/" + brandId + "/" + domain + "/" + platform + "/";
  }
  public static String generateRouterRedirectUrl(int brandId, String domain, String platform) {
    return generateRouterRedirectUrl(DEFAULT_PROVIDER, brandId, domain, platform);
  }
  public static String generateRouterRedirectUrl(int brandId, String domain, String platform, Status status) {
    return generateRouterRedirectUrl(brandId, domain, platform) + status.getName() + "/";
  }
}
"#,
            ),
            (
                "PayResource.java",
                "package com.psp;\npublic class PayResource {}\n",
            ),
        ]);
        check_in(
            r#"
package com.psp;
import com.psp.common.UrlUtil;
import jakarta.ws.rs.GET;
import jakarta.ws.rs.Path;
import jakarta.ws.rs.PathParam;
import jakarta.ws.rs.core.Response;
import java.net.URI;

@Path("/pay")
public class PayResource {
  @GET
  public Response safeOverloaded(@PathParam("brand_id") int brandId, @PathParam("domain") String domain, @PathParam("platform") String platform) throws Exception {
    String url = getRouterUrl(brandId, domain, platform);
    return Response.seeOther(new URI(url + "ok")).build(); //-601
  }

  @GET
  public Response safeServiceGetter(@PathParam("id") String id) throws Exception {
    String url = getService().prepareWithdrawal(id);
    return Response.seeOther(new URI(url)).build(); //-601
  }

  @GET
  public Response unsafeProtected(@PathParam("domain") String domain) throws Exception {
    String url = getUnsafeUrl(domain);
    return Response.seeOther(new URI(url)).build(); //+601
  }

  protected String getRouterUrl(int brandId, String domain, String platform) {
    return UrlUtil.generateRouterRedirectUrl(brandId, domain, platform);
  }

  protected String getUnsafeUrl(String domain) {
    return "https://" + domain;
  }

  WithdrawalSvc getService() { return null; }
}
"#,
            &index,
        );
    }

    #[test]
    fn a_route_pattern_limits_its_parameter() {
        check(
            r#"
class A {
  @GET
  @Path("image/{type: logo|background}")
  void a(@PathParam("type") final String type) throws IOException {
    Files.newInputStream(dir.resolve(type)); //-22
  }
  @GET
  @Path("{id: [a-z0-9\\-]+}/data")
  void b(@PathParam("id") String fileId, @QueryParam("size") String size) throws IOException {
    new FileInputStream("/srv/" + fileId); //-22
    new FileInputStream("/srv/" + fileId + size); //+22
  }
  @GetMapping("/files/{name:.+}")
  void c(@PathVariable String name) throws IOException {
    new FileInputStream("/srv/" + name); //+22
  }
  @GetMapping("/files/{code:[A-Z]{3}}")
  void d(@PathVariable String code) throws IOException {
    new FileInputStream("/srv/" + code); //-22
  }
  @GET
  @Path("{id}/data")
  void e(@PathParam("id") String id) throws IOException {
    new FileInputStream("/srv/" + id); //+22
  }
}
"#,
        );
    }

    #[test]
    fn a_matched_group_holds_what_the_group_allows() {
        check(
            r#"
class A {
  private static final Pattern ID = Pattern.compile("^/f/([a-f0-9]{64})/(.*)$");
  void a(HttpServletRequest req) throws IOException {
    String t = req.getParameter("t");
    Matcher m = ID.matcher(t);
    if (m.find()) {
      new FileInputStream("/srv/" + m.group(1)); //-22
      new FileInputStream("/srv/" + m.group(2)); //+22
      new FileInputStream("/srv/" + m.group(0)); //+22
    }
  }
}
"#,
        );
    }

    #[test]
    fn a_date_holds_no_path() {
        let source = r#"
class A {
  void a(HttpServletRequest req) throws IOException {
    Log.byDay(new Date(req.getParameter("d")));
    Log.byName(req.getParameter("d"));
  }
}
"#;
        let log = r#"
class Log {
  static InputStream byDay(Date day) { return new FileInputStream("/srv/" + day); }
  static InputStream byName(String day) { return new FileInputStream("/srv/" + day); }
}
"#;
        let (_dir, index) = project(&[("A.java", source), ("Log.java", log)]);
        check_in(source, &index);
        let sinks: Vec<u64> = index
            .take_called_sinks()
            .into_values()
            .flatten()
            .filter(|s| s.cwe == "CWE-22")
            .map(|s| s.line)
            .collect();
        assert!(
            !sinks.is_empty() && sinks.iter().all(|line| *line == 4),
            "{sinks:?}"
        );
    }

    #[test]
    fn a_name_without_folders_stays_in_the_folder() {
        check_body(
            r#"
String base = FilenameUtils.getBaseName(t);
String ext = FilenameUtils.getExtension(t);
Files.delete(dir.resolve(base + "." + ext)); //-22
Files.delete(dir.resolve(t + "." + ext)); //+22
Path out = dir.resolve(base + ".pdf");
Files.delete(out); //-22
Files.delete(dir.resolve(base).resolve("a.txt")); //+22
Files.delete(Path.of(t).resolve(base)); //+22
String below = base + "/a.txt";
Files.delete(dir.resolve(below)); //+22
"#,
        );
    }

    #[test]
    fn a_name_can_still_be_the_parent_folder() {
        check(
            r#"
import org.apache.commons.io.FileUtils;
class A {
  void a(HttpServletRequest req, Path dir) throws Exception {
    String name = new File(req.getParameter("t")).getName();
    Path out = dir.resolve(name);
    Files.delete(out); //-22
    FileUtils.deleteDirectory(out.toFile().getParentFile()); //-22
    FileUtils.deleteDirectory(out.toFile()); //+22
  }
}
"#,
        );
    }

    #[test]
    fn a_name_behind_a_slash_stays_in_the_folder() {
        check_body(
            r#"
String name = new File(t).getName();
new FileInputStream(root + "/" + name); //-22
new FileInputStream(root + File.separator + name); //-22
new FileInputStream("/srv/up/" + name); //-22
new FileInputStream(root + "/" + name + "/a.txt"); //+22
new FileInputStream(root + "/" + t); //+22
new FileInputStream(t + "/" + name); //+22
st.executeQuery("SELECT * FROM f WHERE n = '" + name + "'"); //+89
"#,
        );
    }

    #[test]
    fn an_extension_holds_no_parent_step() {
        check_body(
            r#"
String ext = t.substring(t.lastIndexOf('.'));
Files.delete(dir.resolve("logo" + ext)); //-22
int dot = t.lastIndexOf(".");
String end = dot < 0 ? "" : t.substring(dot + 1).toLowerCase();
Files.delete(dir.resolve(UUID.randomUUID() + "." + end)); //-22
String rest = t.substring(t.indexOf('.'));
Files.delete(dir.resolve("logo" + rest)); //+22
"#,
        );
    }

    #[test]
    fn a_temporary_file_is_named_by_the_server() {
        check_body(
            r#"
File a = File.createTempFile("up", t);
Files.delete(a.toPath()); //-22
Path b = Files.createTempFile(dir, t, ".tmp");
Files.delete(b); //-22
Path c = Files.createTempFile(Path.of(t), "up", ".tmp"); //+22
Files.delete(c); //+22
File d = new File(t);
Files.delete(d.toPath()); //+22
"#,
        );
    }

    #[test]
    fn replacing_text_in_a_name_adds_no_folders() {
        check(
            r#"
class A {
  private static final Pattern UNSAFE = Pattern.compile("[^a-zA-Z0-9_-]");
  private static final Pattern SPACES = Pattern.compile("\\s+");
  void a(HttpServletRequest req, Path dir) throws Exception {
    String t = req.getParameter("t");
    String name = Paths.get(t).getFileName().toString();
    Files.delete(dir.resolve(UNSAFE.matcher(t).replaceAll("_"))); //-22
    Files.delete(dir.resolve(SPACES.matcher(name).replaceAll("_"))); //-22
    Files.delete(dir.resolve(name.replaceAll("\\s+", "_"))); //-22
    Files.delete(dir.resolve(SPACES.matcher(t).replaceAll("_"))); //+22
    Files.delete(dir.resolve(name.replace("_", "/"))); //+22
  }
}
"#,
        );
    }

    #[test]
    fn a_check_covers_the_name_too() {
        check(
            r#"
class A {
  void a(HttpServletRequest req, Path folder) throws Exception {
    String id = req.getParameter("id");
    String other = req.getParameter("other");
    Path base = settings.dir();
    Path file = base.resolve(id + ".json").normalize();
    if (!file.startsWith(base)) { throw new IOException("x"); }
    Files.delete(file); //-22
    Files.delete(base.resolve(id + ".tmp")); //-22
    Files.delete(base.resolve(other + ".tmp")); //+22
  }
  void b(HttpServletRequest req, File folder) throws Exception {
    File file = new File(folder, req.getParameter("f"));
    if (!file.toPath().normalize().startsWith(folder.toPath().normalize())) { return; }
    new FileInputStream(file); //-22
  }
  void c(HttpServletRequest req, File folder) throws Exception {
    File file = new File(folder, req.getParameter("f"));
    if (!file.toPath().startsWith(folder.toPath())) { return; }
    new FileInputStream(file); //+22
  }
  void d(HttpServletRequest req, File folder) throws Exception {
    File file = new File(folder, req.getParameter("f"));
    File other = new File(req.getParameter("o"));
    if (!file.toPath().normalize().startsWith(other.toPath().normalize())) { return; }
    new FileInputStream(file); //+22
  }
  void e(HttpServletRequest req, Path folder) throws Exception {
    Path file = folder.resolve(req.getParameter("f")).normalize();
    if (!folder.equals(file.getParent())) { return; }
    Files.delete(file); //-22
  }
}
"#,
        );
    }

    #[test]
    fn a_file_that_is_checked_next_is_not_opened_yet() {
        check(
            r#"
class A {
  void a(HttpServletRequest req, File dir) throws Exception {
    File f = new File(dir, req.getParameter("f")); //-22
    if (!f.getCanonicalPath().startsWith(dir.getCanonicalPath() + File.separator)) { throw new IOException("x"); }
    new FileInputStream(f); //-22
  }
  void b(HttpServletRequest req, File dir) throws Exception {
    File f = new File(dir, req.getParameter("f")); //+22
    f.delete();
    if (!f.getCanonicalPath().startsWith(dir.getCanonicalPath() + File.separator)) { throw new IOException("x"); }
  }
  void c(HttpServletRequest req, File dir) throws Exception {
    File f = new File(dir, req.getParameter("f"));
    if (!f.getCanonicalPath().startsWith(dir.getCanonicalPath())) { log("x"); }
    new FileInputStream(f); //+22
  }
}
"#,
        );
    }

    #[test]
    fn a_quoted_name_cannot_end_its_quotes() {
        check_body(
            r#"
Statement st = con.createStatement();
st.executeQuery("DROP TABLE \"" + t.replace("\"", "\"\"") + "\""); //-89
st.executeQuery("DROP TABLE \"a\".\"" + t.replace("\"", "\"\"") + "\""); //-89
st.executeQuery("DROP TABLE " + t.replace("\"", "\"\"")); //+89
st.executeQuery("DROP TABLE \"a\"" + t.replace("\"", "\"\"")); //+89
st.executeQuery("DROP TABLE \"" + t.replace("'", "''") + "\""); //+89
"#,
        );
    }

    #[test]
    fn a_helper_may_check_the_folder() {
        check(
            r#"
class A {
  void a(HttpServletRequest req, Path folder) throws Exception {
    Path file = folder.resolve(req.getParameter("f"));
    inside(file, folder);
    Files.delete(file); //-22
    Path loose = folder.resolve(req.getParameter("f"));
    near(loose, folder);
    Files.delete(loose); //+22
    Path mine = Path.of(req.getParameter("d"));
    Path third = mine.resolve(req.getParameter("f"));
    inside(third, mine);
    Files.delete(third); //+22
  }
  private void inside(Path path, Path dir) throws IOException {
    Path real = path.toAbsolutePath().normalize();
    if (!real.startsWith(dir.toAbsolutePath().normalize())) { throw new IOException("x"); }
  }
  private void near(Path path, Path dir) throws IOException {
    if (!path.startsWith(dir)) { throw new IOException("x"); }
  }
}
"#,
        );
    }

    #[test]
    fn a_check_that_throws_keeps_the_file_inside() {
        check(
            r#"
class A {
  void a(HttpServletRequest req, File dir) throws Exception {
    File f = new File(dir, req.getParameter("f")); //-22
    if (!FileUtil.isSubdirectoryOf(dir, f)) { throw new IOException("x"); }
    new FileInputStream(f); //-22
  }
  void b(HttpServletRequest req, File dir) throws Exception {
    File f = new File(dir, req.getParameter("f")); //+22
    if (!FileUtil.isSubdirectoryOf(dir, f)) { log("x"); }
    new FileInputStream(f); //+22
  }
  void c(HttpServletRequest req, File dir) throws Exception {
    Path base = dir.toPath().toAbsolutePath().normalize();
    Path p = new File(dir, req.getParameter("f")).toPath().toAbsolutePath().normalize(); //-22
    // The folder itself is no file.
    if (p.equals(base) || !(p.startsWith(base))) { throw new IOException("x"); }
    Files.delete(p); //-22
  }
  void d(HttpServletRequest req, File dir) throws Exception {
    Path base = dir.toPath().toAbsolutePath().normalize();
    Path p = new File(dir, req.getParameter("f")).toPath(); //+22
    if (!p.startsWith(base)) { throw new IOException("x"); }
    Files.delete(p); //+22
  }
}
"#,
        );
    }

    #[test]
    fn a_folder_from_the_settings_is_not_chosen_by_a_request() {
        let (_dir, index) = project(&[(
            "Settings.java",
            r#"package p;
public class Settings {
  public static File folder(String name) throws Exception {
    ResultSet rows = connect().executeQuery("SELECT v FROM settings");
    return new File(rows.getString(1));
  }
}
"#,
        )]);
        check_in(
            r#"package p;
class A {
  void a(HttpServletRequest req) throws Exception {
    File base = Settings.folder("modules");
    File f = new File(base, req.getParameter("f"));
    if (!f.toPath().normalize().startsWith(base.toPath().normalize())) { throw new IOException("x"); }
    new FileOutputStream(f); //-22
  }
  void b(HttpServletRequest req) throws Exception {
    File base = new File(req.getParameter("d"));
    File f = new File(base, req.getParameter("f"));
    if (!f.toPath().normalize().startsWith(base.toPath().normalize())) { throw new IOException("x"); }
    new FileOutputStream(f); //+22
  }
}
"#,
            &index,
        );
    }

    #[test]
    fn a_getter_declared_as_a_number_holds_no_path() {
        let (_dir, index) = project(&[(
            "Stage.java",
            "package p;\npublic interface Stage {\n  long getId();\n  String getName();\n}\n",
        )]);
        check_in(
            r#"package p;
@RestController
class A {
  private File dir;
  @PostMapping("/a")
  void a(@RequestBody Stage stage) {
    new File(dir, String.valueOf(stage.getId())).delete(); //-22
    new File(dir, String.valueOf(stage.getName())).delete(); //+22
  }
}
"#,
            &index,
        );
    }

    #[test]
    fn names_of_tables_are_not_input() {
        check(
            r#"
class A {
  void a(DatabaseMetaData meta, Statement st) throws Exception {
    ResultSet tables = meta.getTables(null, null, "%", null);
    while (tables.next()) {
      st.execute("ALTER TABLE " + tables.getString(3) + " ENABLE TRIGGER ALL"); //-89
    }
    try (ResultSet columns = meta.getColumns(null, null, "t", null)) {
      st.execute("DROP INDEX " + columns.getString(3)); //-89
    }
    ResultSet rows = st.executeQuery("SELECT name FROM t");
    st.execute("DROP TABLE " + rows.getString(1)); //+89
  }
}
"#,
        );
    }

    #[test]
    fn a_template_keeps_the_text_before_its_first_value() {
        let (_dir, index) = project(&[(
            "Routes.java",
            r#"package p;
public class Routes {
  public static class Users {
    public static String show(String name) {
      return StringSubstitutor.replace("/users/${name}/show", Map.of("name", name));
    }
    public static String next(String url) {
      return StringSubstitutor.replace("${url}/show", Map.of("url", url));
    }
  }
}
"#,
        )]);
        check_in(
            r#"package p;
class A {
  void a(HttpServletRequest req, HttpServletResponse res) throws Exception {
    res.sendRedirect(Routes.Users.show(req.getParameter("n"))); //-601
    res.sendRedirect(Routes.Users.next(req.getParameter("n"))); //+601
  }
}
"#,
            &index,
        );
    }
}
