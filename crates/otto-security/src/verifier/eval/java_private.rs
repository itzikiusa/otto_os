//! Values that cross the private methods and private `String` fields of one file. A first pass over
//! the file notes what each call passes and each assignment writes. A second pass starts from it.

use super::java_rules::enclosing_method;
use super::*;

type Span = (u64, u64);

fn text_of<'t>(node: Node<'t>, source: &'t str) -> &'t str {
    &source[node.byte_range()]
}

fn named<'t>(node: Node<'t>, source: &'t str) -> &'t str {
    node.child_by_field_name("name")
        .map_or("", |n| text_of(n, source))
}

/// The method declares a parameter or local variable called `name`.
pub(super) fn hides(method: Node<'_>, source: &str, name: &str) -> bool {
    let mut stack = vec![method];
    while let Some(cur) = stack.pop() {
        if matches!(
            cur.kind(),
            "variable_declarator"
                | "formal_parameter"
                | "spread_parameter"
                | "resource"
                | "catch_formal_parameter"
        ) && named(cur, source) == name
        {
            return true;
        }
        stack.extend(cur.named_children(&mut cur.walk()));
    }
    false
}

/// What the first pass saw at one call or assignment. `Err` when nothing is proven about it.
/// `Ok(None)` when it never runs.
fn seen_at<'m, T>(
    site: Node<'_>,
    methods: &'m [(Node<'_>, Span, MethodAnalysis)],
    pick: impl Fn(&'m MethodAnalysis) -> Option<&'m T>,
) -> Result<Option<&'m T>, ()> {
    let method = enclosing_method(site).ok_or(())?;
    let (_, _, analysis) = methods
        .iter()
        .find(|(node, _, _)| *node == method)
        .ok_or(())?;
    if let Some(value) = pick(analysis) {
        // An incomplete analysis can still show that untrusted data arrives.
        return if analysis.incomplete {
            Err(())
        } else {
            Ok(Some(value))
        };
    }
    let line = site.start_position().row as u64 + 1;
    let never_runs = !analysis.incomplete
        && !analysis.reachable_lines.contains(&line)
        && analysis
            .pruned_ranges
            .iter()
            .any(|&(s, e)| line >= s && line <= e);
    if never_runs {
        Ok(None)
    } else {
        Err(())
    }
}

/// Every place in the file that names a private method or a field.
struct Sites<'t> {
    calls: HashMap<&'t str, Vec<Node<'t>>>,
    declared: HashMap<&'t str, usize>,
    references: HashSet<&'t str>,
    writes: HashMap<&'t str, Vec<Node<'t>>>,
    /// Fields written in a way that is not followed: `x++`, `other.x = …`.
    unclear: HashSet<&'t str>,
    fields: HashMap<&'t str, Vec<Node<'t>>>,
}

impl<'t> Sites<'t> {
    fn of(root: Node<'t>, source: &'t str) -> Self {
        let mut sites = Self {
            calls: HashMap::new(),
            declared: HashMap::new(),
            references: HashSet::new(),
            writes: HashMap::new(),
            unclear: HashSet::new(),
            fields: HashMap::new(),
        };
        let mut stack = vec![root];
        while let Some(cur) = stack.pop() {
            match cur.kind() {
                "method_invocation" => {
                    sites.calls.entry(named(cur, source)).or_default().push(cur);
                }
                "method_declaration" => {
                    *sites.declared.entry(named(cur, source)).or_default() += 1;
                }
                "method_reference" => {
                    if let Some((_, name)) = text_of(cur, source).rsplit_once("::") {
                        sites.references.insert(name.trim());
                    }
                }
                "assignment_expression" => {
                    if let Some(left) = cur.child_by_field_name("left") {
                        let text = text_of(left, source);
                        match (left.kind(), text.strip_prefix("this.")) {
                            ("identifier", _) => {
                                sites.writes.entry(text).or_default().push(cur);
                            }
                            ("field_access", Some(name)) if !name.contains('.') => {
                                sites.writes.entry(name).or_default().push(cur);
                            }
                            _ => {
                                sites
                                    .unclear
                                    .insert(text.rsplit('.').next().unwrap_or(text).trim());
                            }
                        }
                    }
                }
                "update_expression" => {
                    let text = text_of(cur, source).trim_matches(['+', '-']);
                    sites
                        .unclear
                        .insert(text.rsplit('.').next().unwrap_or(text).trim());
                }
                "field_declaration" => {
                    for field in cur.named_children(&mut cur.walk()) {
                        if field.kind() == "variable_declarator" {
                            sites
                                .fields
                                .entry(named(field, source))
                                .or_default()
                                .push(field);
                        }
                    }
                }
                _ => {}
            }
            stack.extend(cur.named_children(&mut cur.walk()));
        }
        sites
    }
}

fn is_text_type(node: Node<'_>, source: &str) -> bool {
    node.child_by_field_name("type")
        .is_some_and(|t| text_of(t, source) == "String")
}

/// Safe values for the `String` parameters of a private method, from all of its callers.
fn passed_values(
    method: Node<'_>,
    source: &str,
    sites: &Sites<'_>,
    methods: &[(Node<'_>, Span, MethodAnalysis)],
) -> Vec<(String, AbstractValue)> {
    let name = named(method, source);
    let Some(list) = method.child_by_field_name("parameters") else {
        return Vec::new();
    };
    if !has_modifier_token(method, source, &["private"])
        || sites.declared.get(name) != Some(&1)
        || sites.references.contains(name)
    {
        return Vec::new();
    }
    let params: Vec<Node<'_>> = list
        .named_children(&mut list.walk())
        .filter(|p| p.kind() == "formal_parameter")
        .collect();
    let mut joined: Option<Vec<AbstractValue>> = None;
    for call in sites.calls.get(name).into_iter().flatten() {
        match seen_at(*call, methods, |a| a.private_args.get(&call.start_byte())) {
            Ok(None) => {}
            Ok(Some(args)) if args.len() == params.len() => {
                joined = Some(match joined {
                    None => args.clone(),
                    Some(known) => known.iter().zip(args).map(|(a, b)| a.join(b)).collect(),
                });
            }
            _ => return Vec::new(),
        }
    }
    params
        .into_iter()
        .zip(joined.unwrap_or_default())
        .filter(|(param, value)| is_text_type(*param, source) && value.is_always_safe())
        .map(|(param, value)| (named(param, source).to_owned(), value))
        .collect()
}

/// What a private `String` field can hold: untrusted data as soon as one method writes it, a
/// constant only when every write is one and no framework can set the field.
fn field_value(
    field: Node<'_>,
    source: &str,
    sites: &Sites<'_>,
    methods: &[(Node<'_>, Span, MethodAnalysis)],
) -> Option<AbstractValue> {
    let name = named(field, source);
    let declaration = field.parent()?;
    if !has_modifier_token(declaration, source, &["private"])
        || !is_text_type(declaration, source)
        || sites.fields.get(name)?.len() != 1
    {
        return None;
    }
    let writes: Vec<Node<'_>> = sites
        .writes
        .get(name)?
        .iter()
        .copied()
        .filter(|write| {
            write
                .child_by_field_name("left")
                .is_some_and(|l| l.kind() == "field_access")
                || !enclosing_method(*write).is_some_and(|m| hides(m, source, name))
        })
        .collect();
    let written: Vec<&AbstractValue> = methods
        .iter()
        .flat_map(|(_, _, analysis)| {
            writes
                .iter()
                .filter_map(|w| analysis.field_writes.get(&w.start_byte()))
        })
        .collect();
    if let Some(tainted) = written.iter().find(|v| v.is_any_tainted()) {
        return Some((*tainted).clone());
    }
    let class = declaration.parent()?.parent()?;
    let is_annotated = [declaration, class].into_iter().any(|node| {
        node.named_children(&mut node.walk())
            .any(|m| m.kind() == "modifiers" && text_of(m, source).contains('@'))
    });
    if writes.is_empty() || is_annotated || sites.unclear.contains(name) {
        return None;
    }
    // Without a first value the field is null, which carries no data.
    let mut value = match field.child_by_field_name("value") {
        None => None,
        Some(first) if first.kind() == "null_literal" => None,
        Some(first) if first.kind() == "string_literal" => Some(AbstractValue::Clean),
        Some(_) => return None,
    };
    for write in writes {
        match seen_at(write, methods, |a| a.field_writes.get(&write.start_byte())) {
            Ok(None) => {}
            Ok(Some(new)) if new.is_always_safe() => {
                value = Some(value.map_or_else(|| new.clone(), |old| old.join(new)));
            }
            _ => return None,
        }
    }
    value
}

/// Runs the second pass over the methods the first one learned something for.
pub(crate) fn share_private_values(
    source: &str,
    tree: &Tree,
    project: &ProjectIndex,
    methods: &mut [(Node<'_>, Span, MethodAnalysis)],
) {
    let sites = Sites::of(tree.root_node(), source);
    let fields: Vec<(&str, AbstractValue)> = sites
        .fields
        .values()
        .flatten()
        .filter_map(|f| Some((named(*f, source), field_value(*f, source, &sites, methods)?)))
        .collect();
    let mut seeds = Vec::new();
    for (index, (method, _, _)) in methods.iter().enumerate() {
        let mut known = passed_values(*method, source, &sites, methods);
        let text = text_of(*method, source);
        for (name, value) in &fields {
            if !text.contains(name) {
                continue;
            }
            known.push((format!("this.{name}"), value.clone()));
            if !hides(*method, source, name) {
                known.push(((*name).to_owned(), value.clone()));
            }
        }
        if !known.is_empty() {
            seeds.push((index, known));
        }
    }
    for (index, known) in seeds {
        let mut env = Env::default();
        env.vars.extend(known);
        let (analysis, _, _) =
            MethodEvaluator::new(source, tree, project, 0).analyze_method(methods[index].0, env);
        methods[index].2 = analysis;
    }
}

impl<'a> MethodEvaluator<'a> {
    pub(super) fn note_private_call(&mut self, call: Node<'a>, args: &[AbstractValue]) {
        let object = call.child_by_field_name("object");
        if self.depth > 0 || object.is_some_and(|o| self.text(o) != "this") {
            return;
        }
        self.analysis
            .private_args
            .entry(call.start_byte())
            .and_modify(|old| {
                for (a, b) in old.iter_mut().zip(args) {
                    *a = a.join(b);
                }
            })
            .or_insert_with(|| args.to_vec());
    }

    pub(super) fn note_field_write(&mut self, write: Node<'a>, value: &AbstractValue) {
        if self.depth > 0 {
            return;
        }
        self.analysis
            .field_writes
            .entry(write.start_byte())
            .and_modify(|old| *old = old.join(value))
            .or_insert_with(|| value.clone());
    }

    /// The body of `while (true) { …; break; }` without its last `break`, when nothing else in it
    /// leaves or repeats the loop.
    pub(super) fn body_that_runs_once(&self, node: Node<'a>) -> Option<Vec<Node<'a>>> {
        let condition = node.child_by_field_name("condition")?;
        if node.kind() != "while_statement" || self.text(condition) != "(true)" {
            return None;
        }
        let body = node.child_by_field_name("body")?;
        let mut parts: Vec<Node<'a>> = body
            .named_children(&mut body.walk())
            .filter(|n| !n.kind().ends_with("comment"))
            .collect();
        let last = parts.pop()?;
        if last.kind() != "break_statement" || last.named_child_count() > 0 {
            return None;
        }
        // Deeper loops keep their own unlabelled jumps, but those are rare enough to give up on.
        let mut stack = parts.clone();
        while let Some(cur) = stack.pop() {
            if cur.kind() == "continue_statement" || cur.kind() == "break_statement" {
                return None;
            }
            stack.extend(cur.named_children(&mut cur.walk()));
        }
        Some(parts)
    }

    /// `"[name='" + escapeXml(x) + "'"`: escaped quotes cannot end the text they stand in.
    pub(super) fn in_xpath_quotes(
        &self,
        left: Option<Node<'a>>,
        value: AbstractValue,
    ) -> AbstractValue {
        let (AbstractValue::Sanitized(mask) | AbstractValue::SafeFor(mask)) = value else {
            return value;
        };
        let mut before = left;
        while let Some(node) = before.filter(|n| n.kind() == "binary_expression") {
            before = node.child_by_field_name("right");
        }
        let quoted = before.is_some_and(|n| {
            let text = self.text(n);
            // An odd number of quotes means the last one opens.
            n.kind() == "string_literal"
                && (text.ends_with("='\"") || text.ends_with("=\\\"\"") || text.ends_with(",'\""))
        });
        if mask & XML_ESCAPED != 0 && quoted {
            value.with_sanitized(CWE_MASK_XPATHI)
        } else {
            value
        }
    }

    /// Keys written in the source.
    pub(super) fn check_fixed_key(
        &mut self,
        line: u64,
        class: &str,
        arg_list: Option<Node<'a>>,
        env: &Env,
    ) {
        let Some(key) = arg_list
            .filter(|_| class == "SecretKeySpec")
            .and_then(|al| al.named_child(0))
        else {
            return;
        };
        let text = key
            .child_by_field_name("object")
            .filter(|_| self.text(key).contains(".getBytes("))
            .filter(|o| {
                o.kind() == "identifier"
                    && enclosing_method(*o).is_some_and(|m| hides(m, self.source, self.text(*o)))
            });
        let is_fixed = match text {
            // The last assignment above can sit in another branch, so ask what the variable holds.
            Some(text) => match env.get_var(self.text(text)) {
                AbstractValue::ConstStr(s) => !s.is_empty() && self.is_given_here(text),
                _ => self.only_holds_literals(text),
            },
            None => {
                self.is_fixed_bytes(key)
                    || key.child_by_field_name("object").is_some_and(|o| {
                        o.kind() == "identifier"
                            && self.text(key).contains(".getBytes(")
                            && matches!(env.get_var(self.text(o)), AbstractValue::ConstStr(s) if !s.is_empty())
                    })
            }
        };
        if is_fixed {
            self.report(
                line,
                "CWE-321",
                "otto.verifier.java.hardcoded-key",
                "The encryption key is written in the source. Load it from a secret store.",
            );
        }
    }

    /// The value of a parameter is written in this file when a call here passes a literal or a
    /// constant. One passed by another file, such as a test, says nothing about this class.
    fn is_given_here(&self, var: Node<'a>) -> bool {
        let Some(method) = enclosing_method(var) else {
            return false;
        };
        let at = method.child_by_field_name("parameters").and_then(|list| {
            list.named_children(&mut list.walk())
                .filter(|p| p.kind() == "formal_parameter")
                .position(|p| named(p, self.source) == self.text(var))
        });
        let Some(at) = at else {
            return true;
        };
        let name = named(method, self.source);
        let mut stack = vec![self.file_tree.root_node()];
        while let Some(cur) = stack.pop() {
            if cur.kind() == "method_invocation" && named(cur, self.source) == name {
                let passed = self
                    .arg_nodes(cur.child_by_field_name("arguments"))
                    .get(at)
                    .map(|arg| self.given_value(*arg));
                if passed.is_some_and(|v| v.kind() == "string_literal") {
                    return true;
                }
            }
            stack.extend(cur.named_children(&mut cur.walk()));
        }
        false
    }

    /// `statement.execute()` runs the SQL it was prepared from. Safe when every value this method
    /// gives `statement` is null or a `prepareStatement` call with safe SQL.
    pub(super) fn note_prepared_run(&mut self, line: u64, method: &str, object: Option<Node<'a>>) {
        if !matches!(method, "execute" | "executeQuery" | "executeUpdate") {
            return;
        }
        let Some(object) = object.filter(|o| o.kind() == "identifier") else {
            return;
        };
        let Some(body) = enclosing_method(object) else {
            return;
        };
        let name = self.text(object);
        let mut prepared = Vec::new();
        let mut stack = vec![body];
        while let Some(cur) = stack.pop() {
            let value = match cur.kind() {
                "variable_declarator" if named(cur, self.source) == name => {
                    cur.child_by_field_name("value")
                }
                "assignment_expression"
                    if cur.child_by_field_name("left").map(|l| self.text(l)) == Some(name) =>
                {
                    cur.child_by_field_name("right")
                }
                "formal_parameter" | "resource" if named(cur, self.source) == name => return,
                _ => None,
            };
            if let Some(value) = value.filter(|v| v.kind() != "null_literal") {
                if value.kind() != "method_invocation"
                    || named(value, self.source) != "prepareStatement"
                {
                    return;
                }
                prepared.push(self.line_of(value));
            }
            stack.extend(cur.named_children(&mut cur.walk()));
        }
        let all_safe = !prepared.is_empty()
            && prepared.iter().all(|line| {
                self.analysis
                    .line_sink_args
                    .get(&(*line, CWE_MASK_SQLI))
                    .is_some_and(|args| args.iter().all(AbstractValue::is_always_safe))
            });
        if all_safe {
            self.record_sink_args(line, CWE_MASK_SQLI, &[AbstractValue::Clean]);
        }
    }

    /// Every value the method gives this variable is a literal or null.
    fn only_holds_literals(&self, var: Node<'a>) -> bool {
        let Some(method) = enclosing_method(var) else {
            return false;
        };
        let name = self.text(var);
        let mut found = false;
        let mut stack = vec![method];
        while let Some(cur) = stack.pop() {
            let value = match cur.kind() {
                "variable_declarator" if named(cur, self.source) == name => {
                    cur.child_by_field_name("value")
                }
                "assignment_expression"
                    if cur.child_by_field_name("left").map(|l| self.text(l)) == Some(name) =>
                {
                    cur.child_by_field_name("right")
                }
                "formal_parameter" if named(cur, self.source) == name => return false,
                _ => None,
            };
            match value.map(|v| (v.kind(), self.text(v))) {
                None | Some(("null_literal", _)) => {}
                Some(("string_literal", text)) => found |= text.len() > 2,
                Some(_) => return false,
            }
            stack.extend(cur.named_children(&mut cur.walk()));
        }
        found
    }
}
