//! AST-based cross-file HTML sanitizer prover for Svelte `{@html <expr>}` findings.
//!
//! Uses `tree-sitter-typescript` on `<script>` blocks and imported `.ts`/`.js` modules to prove
//! whether every value reaching `{@html <expr>}` is produced by a genuine HTML sanitizer, HTML
//! entity escaper, or syntax highlighter. Any unverified path — raw props (`export let`, `$props`),
//! SvelteKit `data.*`/`$page.*`, unsanitized `marked()`/`markdownIt`, or unknown external calls —
//! stays reported as CWE-79.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tree_sitter::{Node, Tree};

use super::Sources;
use crate::verifier::polyglot::{parse_poly, PolyLang};

pub(super) const CLEANED_MARKUP: &str =
    "The HTML goes through a function that cleans or escapes it.";

/// Returns `Some(CLEANED_MARKUP)` iff EVERY `{@html ...}` expression on `line` is provably
/// sanitized or HTML-escaped through AST dataflow (intra-file or cross-file).
pub(super) fn svelte_html_cleaned_note(
    src: &mut Sources<'_>,
    path: &str,
    line: u64,
) -> Option<&'static str> {
    let raw_line = src.line(path, line);
    if !raw_line.contains("{@html") {
        return None;
    }
    let mut window = raw_line.clone();
    for extra in 1..=4 {
        let next = src.line(path, line + extra);
        if next.is_empty() {
            break;
        }
        window.push('\n');
        window.push_str(&next);
    }
    let exprs = extract_svelte_html_exprs(&window, raw_line.len());
    if exprs.is_empty() {
        return None;
    }
    let file_lines = src.lines(path).to_vec();
    if file_lines.is_empty() {
        return None;
    }
    let line_idx = (line as usize).saturating_sub(1).min(file_lines.len() - 1);

    // Combine `<script>` blocks with nearby `{@const ...}` bindings in the enclosing template.
    let mut script = extract_svelte_script_text(&file_lines);
    let const_start = line_idx.saturating_sub(60);
    for l in &file_lines[const_start..=line_idx] {
        let mut rest = l.as_str();
        while let Some(pos) = rest.find("{@const ") {
            let after = &rest[pos + "{@const ".len()..];
            if let Some(end) = find_balanced_brace_end(after) {
                script.push_str("const ");
                script.push_str(after[..end].trim());
                script.push_str(";\n");
                rest = &after[end + 1..];
            } else {
                break;
            }
        }
    }

    let script_tree = parse_poly(PolyLang::TypeScript, &script)?;
    let model = ScriptModel::build(&script, &script_tree);
    let each_bindings = extract_enclosing_each_bindings(&file_lines, line_idx);
    let tag_guard = extract_enclosing_tag_guard(&file_lines, line_idx);

    let mut ctx = EvalCtx {
        src,
        path,
        script: &script,
        model: &model,
        each_bindings: &each_bindings,
        tag_guard: tag_guard.as_ref(),
        visiting_vars: HashSet::new(),
        visiting_fns: HashSet::new(),
        fn_param_bindings: Vec::new(),
    };

    for expr in &exprs {
        let wrapped = format!("({expr});");
        let expr_tree = parse_poly(PolyLang::TypeScript, &wrapped)?;
        let root_expr = first_expr_in_wrapper(expr_tree.root_node())?;
        if ctx.expr_check(root_expr, &wrapped, &[], 0) != Check::Safe {
            return None;
        }
    }
    Some(CLEANED_MARKUP)
}

// ---------------------------------------------------------------------------
// Template extraction helpers (balanced Svelte `{...}` directives)
// ---------------------------------------------------------------------------

fn find_balanced_brace_end(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
            i += 1;
            continue;
        }
        match b {
            b'\'' | b'"' | b'`' => quote = Some(b),
            b'{' => depth += 1,
            b'}' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn extract_svelte_html_exprs(window: &str, first_line_len: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut offset = 0usize;
    while offset < first_line_len {
        let Some(rel_pos) = window[offset..first_line_len].find("{@html") else {
            break;
        };
        let pos = offset + rel_pos;
        let after = &window[pos + "{@html".len()..];
        let trimmed = after.trim_start();
        if after.len() == trimmed.len() {
            offset = pos + "{@html".len();
            continue;
        }
        let Some(end_idx) = find_balanced_brace_end(trimmed) else {
            break;
        };
        out.push(trimmed[..end_idx].trim().to_owned());
        offset = (pos + "{@html".len()) + (after.len() - trimmed.len()) + end_idx + 1;
    }
    out
}

fn extract_svelte_script_text(lines: &[String]) -> String {
    let mut out = String::new();
    let mut in_script = false;
    for l in lines {
        let trimmed = l.trim();
        if !in_script && trimmed.starts_with("<script") && trimmed.contains('>') {
            in_script = true;
            if let Some((_, after)) = l.split_once('>') {
                if let Some((body, _)) = after.split_once("</script>") {
                    out.push_str(body);
                    out.push('\n');
                    in_script = false;
                } else {
                    out.push_str(after);
                    out.push('\n');
                }
            }
            continue;
        }
        if in_script {
            if let Some((body, _)) = l.split_once("</script>") {
                out.push_str(body);
                out.push('\n');
                in_script = false;
            } else {
                out.push_str(l);
                out.push('\n');
            }
        }
    }
    out
}

/// Tracks enclosing `{#each <coll> as <var>}` and `{#each <coll> as { a, b }}` blocks using
/// open/close nesting. On the target line itself, stops at `{@html` so a closing `{/each}`
/// later on the same line does not pop the enclosing binding.
fn extract_enclosing_each_bindings(lines: &[String], line_idx: usize) -> Vec<(String, String)> {
    let mut stack: Vec<Vec<(String, String)>> = Vec::new();
    let start = line_idx.saturating_sub(80);
    for (off, l) in lines[start..=line_idx].iter().enumerate() {
        let slice = if start + off == line_idx {
            l.find("{@html").map_or(l.as_str(), |pos| &l[..pos])
        } else {
            l.as_str()
        };
        let mut rest = slice;
        while let Some(pos) = rest.find('{') {
            let sub = &rest[pos..];
            if let Some(after) = sub.strip_prefix("{#each ") {
                if let Some(close) = find_balanced_brace_end(after) {
                    let header = after[..close].trim();
                    let mut pairs = Vec::new();
                    if let Some((coll_raw, as_part)) = header.split_once(" as ") {
                        let coll = coll_raw.trim();
                        let ap = as_part.trim();
                        if !coll.is_empty() {
                            if let Some(obj_inner) = ap
                                .strip_prefix('{')
                                .and_then(|r| r.split_once('}').map(|(inner, _)| inner))
                            {
                                for part in obj_inner.split(',') {
                                    let p = part.trim();
                                    let (field, local) = match p.split_once(':') {
                                        Some((k, v)) => (k.trim(), v.trim()),
                                        None => (p, p),
                                    };
                                    let local = local.split('=').next().unwrap_or(local).trim();
                                    if !field.is_empty()
                                        && !local.is_empty()
                                        && field.chars().all(is_ident_char)
                                        && local.chars().all(is_ident_char)
                                    {
                                        pairs.push((local.to_owned(), format!("{coll}.{field}")));
                                    }
                                }
                            } else {
                                let binding = ap.split([',', '(']).next().unwrap_or("").trim();
                                if !binding.is_empty() && binding.chars().all(is_ident_char) {
                                    pairs.push((binding.to_owned(), coll.to_owned()));
                                }
                            }
                        }
                    }
                    stack.push(pairs);
                    rest = &after[close + 1..];
                    continue;
                }
            } else if let Some(after_each) = sub.strip_prefix("{/each}") {
                stack.pop();
                rest = after_each;
                continue;
            }
            rest = &sub[1..];
        }
    }
    stack.into_iter().flatten().collect()
}

/// Discriminated union guard in an enclosing `{#if var?.field === 'val'}` / `{:else if ...}` block.
#[derive(Clone, Debug)]
struct TagGuard {
    var: String,
    field: String,
    value: String,
}

fn extract_enclosing_tag_guard(lines: &[String], line_idx: usize) -> Option<TagGuard> {
    let start = line_idx.saturating_sub(15);
    for l in lines[start..=line_idx].iter().rev() {
        let t = l.trim();
        let cond = t
            .strip_prefix("{#if ")
            .or_else(|| t.strip_prefix("{:else if "))
            .and_then(|r| r.split_once('}').map(|(c, _)| c.trim()));
        let Some(cond) = cond else {
            if t.contains("{/if}") {
                break;
            }
            continue;
        };
        if let Some((lhs, rhs)) = cond.split_once("===") {
            let lhs = lhs.trim();
            let rhs = rhs.trim().trim_matches(['\'', '"']);
            if let Some((var, field)) = lhs.split_once("?.").or_else(|| lhs.split_once('.')) {
                let var = var.trim();
                let field = field.trim();
                if !var.is_empty()
                    && !field.is_empty()
                    && !rhs.is_empty()
                    && var.chars().all(is_ident_char)
                    && field.chars().all(is_ident_char)
                {
                    return Some(TagGuard {
                        var: var.to_owned(),
                        field: field.to_owned(),
                        value: rhs.to_owned(),
                    });
                }
            }
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Tree-sitter `<script>` index
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ImportSpec {
    module: String,
    orig_name: String,
}

#[derive(Clone, Copy)]
struct WriteSite<'a> {
    rhs: Node<'a>,
    /// Enclosing `if (field === 'val')` guard when present, for discriminated unions.
    guard_field: Option<(&'a str, &'a str)>,
}

struct ScriptModel<'a> {
    imports: HashMap<String, ImportSpec>,
    prop_names: HashSet<String>,
    /// Type name for `$props()` destructured props (e.g. `row` -> `"Row"`).
    prop_types: HashMap<String, String>,
    /// Class/interface type annotations or `new Class(...)` for local variables.
    ctor_types: HashMap<String, String>,
    local_fns: HashMap<String, Node<'a>>,
    var_writes: HashMap<String, Vec<WriteSite<'a>>>,
    /// Map/Array mutator writes: `m.set(k, v)` / `arr.push(v)` -> vec of value nodes.
    collection_writes: HashMap<String, Vec<Node<'a>>>,
    /// Promise `.then((param) => ...)` parameter origins: `(scope_start, scope_end, param_name) -> call_node`.
    then_params: Vec<(usize, usize, String, Node<'a>)>,
    /// Array `.map((elem, i) => ...)` first parameter origins: `(scope_start, scope_end, param_name) -> receiver_node`.
    map_params: Vec<(usize, usize, String, Node<'a>)>,
    /// Byte spans guarded by `typeof ident === 'number' | 'boolean'` (cannot contain `<`).
    prim_guarded: Vec<(usize, usize, String)>,
}

impl<'a> ScriptModel<'a> {
    fn build(src: &'a str, tree: &'a Tree) -> Self {
        let mut m = Self {
            imports: HashMap::new(),
            prop_names: HashSet::new(),
            prop_types: HashMap::new(),
            ctor_types: HashMap::new(),
            local_fns: HashMap::new(),
            var_writes: HashMap::new(),
            collection_writes: HashMap::new(),
            then_params: Vec::new(),
            map_params: Vec::new(),
            prim_guarded: Vec::new(),
        };
        let mut iface_fields: HashMap<String, HashMap<String, String>> = HashMap::new();
        m.collect_interfaces(tree.root_node(), src, &mut iface_fields);
        m.walk(tree.root_node(), src, None, &iface_fields);
        m
    }

    fn collect_interfaces(
        &self,
        node: Node<'a>,
        src: &'a str,
        out: &mut HashMap<String, HashMap<String, String>>,
    ) {
        if node.kind() == "interface_declaration" {
            if let (Some(name_n), Some(body_n)) = (
                node.child_by_field_name("name"),
                node.child_by_field_name("body"),
            ) {
                let iname = node_text(name_n, src).trim().to_owned();
                let mut fields = HashMap::new();
                let mut c = body_n.walk();
                for ch in body_n.named_children(&mut c) {
                    if ch.kind() == "property_signature" {
                        if let (Some(k), Some(ty)) = (
                            ch.child_by_field_name("name"),
                            ch.child_by_field_name("type"),
                        ) {
                            let fname = node_text(k, src).trim().to_owned();
                            let tname = extract_primary_type_ident(ty, src);
                            if let Some(t) = tname {
                                fields.insert(fname, t);
                            }
                        }
                    }
                }
                out.insert(iname, fields);
            }
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            self.collect_interfaces(ch, src, out);
        }
    }

    fn walk(
        &mut self,
        node: Node<'a>,
        src: &'a str,
        guard: Option<(&'a str, &'a str)>,
        ifaces: &HashMap<String, HashMap<String, String>>,
    ) {
        match node.kind() {
            "import_statement" => {
                self.record_import(node, src);
                return;
            }
            "export_statement" => {
                // `export let bioHtml = '';` (Svelte 4 prop)
                if let Some(decl) = node.child_by_field_name("declaration") {
                    if decl.kind() == "lexical_declaration"
                        && node_text(decl, src).trim_start().starts_with("let ")
                    {
                        let mut c = decl.walk();
                        for ch in decl.named_children(&mut c) {
                            if ch.kind() == "variable_declarator" {
                                if let Some(name) = ch.child_by_field_name("name") {
                                    if name.kind() == "identifier" {
                                        self.prop_names
                                            .insert(node_text(name, src).trim().to_owned());
                                    }
                                }
                            }
                        }
                    }
                }
            }
            "function_declaration" => {
                if let Some(name) = node.child_by_field_name("name") {
                    let fname = node_text(name, src).trim().to_owned();
                    if !fname.is_empty() {
                        self.local_fns.insert(fname, node);
                    }
                }
            }
            "variable_declarator" => {
                self.record_declarator(node, src, guard, ifaces);
            }
            "assignment_expression" => {
                if let (Some(lhs), Some(rhs)) = (
                    node.child_by_field_name("left"),
                    node.child_by_field_name("right"),
                ) {
                    if lhs.kind() == "identifier" {
                        let vname = node_text(lhs, src).trim().to_owned();
                        self.var_writes.entry(vname).or_default().push(WriteSite {
                            rhs,
                            guard_field: guard,
                        });
                    } else if lhs.kind() == "subscript_expression" {
                        if let Some(obj) = lhs.child_by_field_name("object") {
                            if obj.kind() == "identifier" {
                                let vname = node_text(obj, src).trim().to_owned();
                                self.collection_writes.entry(vname).or_default().push(rhs);
                            }
                        }
                    }
                }
            }
            "call_expression" => {
                self.record_call_effects(node, src);
            }
            "if_statement" => {
                let cond_guard = extract_if_eq_guard(node, src);
                if let Some(cons) = node.child_by_field_name("consequence") {
                    for ident in extract_primitive_typeof_guards(node, src) {
                        self.prim_guarded
                            .push((cons.start_byte(), cons.end_byte(), ident));
                    }
                    self.walk(cons, src, cond_guard.or(guard), ifaces);
                }
                if let Some(alt) = node.child_by_field_name("alternative") {
                    self.walk(alt, src, guard, ifaces);
                }
                return;
            }
            _ => {}
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            self.walk(ch, src, guard, ifaces);
        }
    }

    fn record_import(&mut self, node: Node<'a>, src: &'a str) {
        let Some(source_node) = node.child_by_field_name("source") else {
            return;
        };
        let module = unquote(node_text(source_node, src));
        if module.is_empty() {
            return;
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            if ch.kind() == "import_clause" {
                self.record_import_clause(ch, src, &module);
            }
        }
    }

    fn record_import_clause(&mut self, clause: Node<'a>, src: &'a str, module: &str) {
        let mut c = clause.walk();
        for ch in clause.named_children(&mut c) {
            match ch.kind() {
                "identifier" => {
                    let local = node_text(ch, src).trim().to_owned();
                    self.imports.insert(
                        local.clone(),
                        ImportSpec {
                            module: module.to_owned(),
                            orig_name: local,
                        },
                    );
                }
                "named_imports" => {
                    let mut nc = ch.walk();
                    for spec in ch.named_children(&mut nc) {
                        if spec.kind() == "import_specifier" {
                            let orig = spec
                                .child_by_field_name("name")
                                .map(|n| node_text(n, src).trim().to_owned())
                                .unwrap_or_default();
                            let local = spec
                                .child_by_field_name("alias")
                                .map(|n| node_text(n, src).trim().to_owned())
                                .unwrap_or_else(|| orig.clone());
                            if !local.is_empty() && !orig.is_empty() {
                                self.imports.insert(
                                    local,
                                    ImportSpec {
                                        module: module.to_owned(),
                                        orig_name: orig,
                                    },
                                );
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn record_declarator(
        &mut self,
        node: Node<'a>,
        src: &'a str,
        guard: Option<(&'a str, &'a str)>,
        ifaces: &HashMap<String, HashMap<String, String>>,
    ) {
        let Some(name_n) = node.child_by_field_name("name") else {
            return;
        };
        let val_opt = node.child_by_field_name("value");

        // Record `let { a, b }: Props = $props()`
        if let Some(val) = val_opt {
            if node_text(val, src).trim().starts_with("$props(") {
                let props_iface = node
                    .child_by_field_name("type")
                    .and_then(|t| extract_primary_type_ident(t, src));
                let mut bound = Vec::new();
                collect_pattern_idents(name_n, src, &mut bound);
                for ident in bound {
                    self.prop_names.insert(ident.clone());
                    if let Some(ref pi) = props_iface {
                        if let Some(ty) = ifaces.get(pi).and_then(|f| f.get(&ident)) {
                            self.prop_types.insert(ident, ty.clone());
                        }
                    }
                }
                return;
            }
            // Record `const { renderNote } = await import('...')`
            // or `const [md, { renderNote }] = await Promise.all([..., import('...')])`
            self.record_dynamic_import_binding(name_n, val, src);
        }

        if name_n.kind() == "identifier" {
            let vname = node_text(name_n, src).trim().to_owned();
            if let Some(ty_node) = node.child_by_field_name("type") {
                // `let reader: typeof import('./render');`
                if let Some(mod_spec) = extract_typeof_import_spec(ty_node, src) {
                    self.imports.insert(
                        vname.clone(),
                        ImportSpec {
                            module: mod_spec,
                            orig_name: String::new(),
                        },
                    );
                } else if let Some(ty) = extract_primary_type_ident(ty_node, src) {
                    if ty.starts_with(|c: char| c.is_ascii_uppercase()) {
                        self.ctor_types.insert(vname.clone(), ty);
                    }
                }
            }
            if let Some(val) = val_opt {
                if matches!(val.kind(), "arrow_function" | "function_expression") {
                    self.local_fns.insert(vname.clone(), val);
                }
                if val.kind() == "new_expression" {
                    if let Some(ctor) = val.child_by_field_name("constructor") {
                        let cname = node_text(ctor, src).trim().to_owned();
                        if cname.starts_with(|c: char| c.is_ascii_uppercase())
                            && cname.chars().all(is_ident_char)
                        {
                            self.ctor_types.insert(vname.clone(), cname);
                        }
                    }
                }
                self.var_writes.entry(vname).or_default().push(WriteSite {
                    rhs: val,
                    guard_field: guard,
                });
            }
        } else if name_n.kind() == "object_pattern" {
            // `const { preview, libraryPreview } = createTilePreviewMemo(...)`
            if let Some(val) = val_opt {
                let mut bound = Vec::new();
                collect_pattern_idents(name_n, src, &mut bound);
                for vname in bound {
                    if !self.imports.contains_key(&vname) {
                        self.var_writes.entry(vname).or_default().push(WriteSite {
                            rhs: val,
                            guard_field: guard,
                        });
                    }
                }
            }
        }
    }

    fn record_dynamic_import_binding(&mut self, pattern: Node<'a>, val: Node<'a>, src: &'a str) {
        let inner = unwrap_transparent(val);
        if let Some(spec) = extract_dynamic_import_spec(inner, src) {
            self.bind_pattern_to_import(pattern, &spec, src);
            return;
        }
        // `await Promise.all([a, import('...')])` paired with `[x, { fn }]`
        if pattern.kind() == "array_pattern" && inner.kind() == "call_expression" {
            let callee = inner
                .child_by_field_name("function")
                .map(|n| node_text(n, src).trim())
                .unwrap_or("");
            if callee == "Promise.all" {
                if let Some(args) = inner.child_by_field_name("arguments") {
                    if let Some(arr) = args.named_child(0).filter(|n| n.kind() == "array") {
                        let mut pc = pattern.walk();
                        let pats: Vec<Node<'a>> = pattern.named_children(&mut pc).collect();
                        let mut ac = arr.walk();
                        let elems: Vec<Node<'a>> = arr.named_children(&mut ac).collect();
                        for (p, e) in pats.into_iter().zip(elems) {
                            if let Some(spec) = extract_dynamic_import_spec(e, src) {
                                self.bind_pattern_to_import(p, &spec, src);
                            }
                        }
                    }
                }
            }
        }
    }

    fn bind_pattern_to_import(&mut self, pattern: Node<'a>, module: &str, src: &'a str) {
        match pattern.kind() {
            "object_pattern" => {
                let mut c = pattern.walk();
                for ch in pattern.named_children(&mut c) {
                    match ch.kind() {
                        "shorthand_property_identifier_pattern" => {
                            let name = node_text(ch, src).trim().to_owned();
                            if !name.is_empty() {
                                self.imports.insert(
                                    name.clone(),
                                    ImportSpec {
                                        module: module.to_owned(),
                                        orig_name: name,
                                    },
                                );
                            }
                        }
                        "pair_pattern" => {
                            let orig = ch
                                .child_by_field_name("key")
                                .map(|n| node_text(n, src).trim().to_owned())
                                .unwrap_or_default();
                            let local = ch
                                .child_by_field_name("value")
                                .map(|n| node_text(n, src).trim().to_owned())
                                .unwrap_or_default();
                            if !orig.is_empty() && !local.is_empty() {
                                self.imports.insert(
                                    local,
                                    ImportSpec {
                                        module: module.to_owned(),
                                        orig_name: orig,
                                    },
                                );
                            }
                        }
                        _ => {}
                    }
                }
            }
            "identifier" => {
                let name = node_text(pattern, src).trim().to_owned();
                if !name.is_empty() {
                    self.imports.insert(
                        name.clone(),
                        ImportSpec {
                            module: module.to_owned(),
                            orig_name: name,
                        },
                    );
                }
            }
            _ => {}
        }
    }

    fn record_call_effects(&mut self, call: Node<'a>, src: &'a str) {
        let Some(func) = call.child_by_field_name("function") else {
            return;
        };
        if func.kind() != "member_expression" {
            return;
        }
        let Some(obj) = func.child_by_field_name("object") else {
            return;
        };
        let Some(prop) = func.child_by_field_name("property") else {
            return;
        };
        let method = node_text(prop, src).trim();
        let Some(args) = call.child_by_field_name("arguments") else {
            return;
        };

        // `map.set(k, val)` / `arr.push(val)`
        if obj.kind() == "identifier" {
            let vname = node_text(obj, src).trim().to_owned();
            if method == "set" {
                if let Some(val) = args.named_child(1) {
                    self.collection_writes.entry(vname).or_default().push(val);
                }
            } else if method == "push" {
                let mut ac = args.walk();
                for arg in args.named_children(&mut ac) {
                    self.collection_writes
                        .entry(vname.clone())
                        .or_default()
                        .push(arg);
                }
            }
        }

        // `arr.map((elem, i) => ...)` / `arr.flatMap((elem) => ...)`
        if matches!(method, "map" | "flatMap") {
            if let Some(cb) = args
                .named_child(0)
                .filter(|c| matches!(c.kind(), "arrow_function" | "function_expression"))
            {
                if let Some(first_param) = fn_param_nodes(cb).into_iter().next() {
                    let mut pnames = Vec::new();
                    collect_pattern_idents(first_param, src, &mut pnames);
                    for pname in pnames {
                        self.map_params
                            .push((cb.start_byte(), cb.end_byte(), pname, obj));
                    }
                }
            }
        }

        // `promiseExpr.then((param) => { ... })`
        if method == "then" {
            let Some(cb) = args.named_child(0) else {
                return;
            };
            if !matches!(cb.kind(), "arrow_function" | "function_expression") {
                return;
            }
            // Dynamic import: `import('./md').then(({ renderMarkdownGfm }) => ...)`
            if let Some(spec) = extract_dynamic_import_spec(obj, src) {
                for p in fn_param_nodes(cb) {
                    self.bind_pattern_to_import(p, &spec, src);
                }
                return;
            }
            // `Promise.all([..., import('./md')]).then(([..., { renderMarkdownGfm }]) => ...)`
            let inner_obj = unwrap_transparent(obj);
            if inner_obj.kind() == "call_expression"
                && inner_obj
                    .child_by_field_name("function")
                    .is_some_and(|f| node_text(f, src).trim() == "Promise.all")
            {
                if let Some(first_param) = fn_param_nodes(cb).into_iter().next() {
                    if first_param.kind() == "array_pattern" {
                        self.record_dynamic_import_binding(first_param, inner_obj, src);
                    }
                }
            }
            // Promise result: `renderMermaid(...).then((r) => { svg = r.svg; })`
            let mut param_names = Vec::new();
            for p in fn_param_nodes(cb) {
                collect_pattern_idents(p, src, &mut param_names);
            }
            for pname in param_names {
                self.then_params
                    .push((cb.start_byte(), cb.end_byte(), pname, obj));
            }
        }
    }
}

// ---------------------------------------------------------------------------
// AST dataflow evaluator
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Check {
    Safe,
    Cycle,
    Unsafe,
}

impl Check {
    fn and(self, other: Self) -> Self {
        match (self, other) {
            (Self::Unsafe, _) | (_, Self::Unsafe) => Self::Unsafe,
            (Self::Safe, _) | (_, Self::Safe) => Self::Safe,
            (Self::Cycle, Self::Cycle) => Self::Cycle,
        }
    }
    fn from_bool(b: bool) -> Self {
        if b {
            Self::Safe
        } else {
            Self::Unsafe
        }
    }
}

struct EvalCtx<'a, 's> {
    src: &'a mut Sources<'s>,
    path: &'a str,
    script: &'a str,
    model: &'a ScriptModel<'a>,
    each_bindings: &'a [(String, String)],
    tag_guard: Option<&'a TagGuard>,
    visiting_vars: HashSet<(String, Vec<String>)>,
    visiting_fns: HashSet<String>,
    /// Active call-site parameter bindings for local `<script>` helper calls: `(param_name, arg_node)`.
    fn_param_bindings: Vec<(String, Node<'a>)>,
}

impl<'a, 's> EvalCtx<'a, 's> {
    fn expr_check(&mut self, node: Node<'_>, src_text: &str, props: &[&str], depth: u8) -> Check {
        if depth > 64 {
            return Check::Unsafe;
        }
        let n = unwrap_transparent(node);
        match n.kind() {
            "string" => {
                let s = unquote(node_text(n, src_text));
                Check::from_bool(!s.contains('<'))
            }
            "template_string" => {
                let txt = node_text(n, src_text);
                if !txt.contains("${") {
                    return Check::from_bool(!txt.contains('<'));
                }
                if txt.to_ascii_lowercase().contains("<script") {
                    return Check::Unsafe;
                }
                let mut c = n.walk();
                let mut acc = Check::Cycle;
                let mut any_sub = false;
                for ch in n.named_children(&mut c) {
                    if ch.kind() == "template_substitution" {
                        any_sub = true;
                        let Some(inner) = ch.named_child(0) else {
                            return Check::Unsafe;
                        };
                        acc = acc.and(self.expr_check(inner, src_text, &[], depth + 1));
                        if acc == Check::Unsafe {
                            return Check::Unsafe;
                        }
                    }
                }
                if any_sub {
                    acc
                } else {
                    Check::Unsafe
                }
            }
            "null" | "undefined" | "number" | "true" | "false" => Check::Safe,
            "sequence_expression" => {
                let count = n.named_child_count();
                if count == 0 {
                    return Check::Unsafe;
                }
                n.named_child((count - 1) as u32)
                    .map_or(Check::Unsafe, |last| {
                        self.expr_check(last, src_text, props, depth + 1)
                    })
            }
            "ternary_expression" => {
                let (Some(cons), Some(alt)) = (
                    n.child_by_field_name("consequence"),
                    n.child_by_field_name("alternative"),
                ) else {
                    return Check::Unsafe;
                };
                let c_res = self.expr_check(cons, src_text, props, depth + 1);
                let a_res = self.expr_check(alt, src_text, props, depth + 1);
                if !props.is_empty()
                    && c_res == Check::Safe
                    && a_res == Check::Unsafe
                    && self.is_map_param_passthrough(alt, src_text)
                {
                    return Check::Safe;
                }
                if !props.is_empty()
                    && a_res == Check::Safe
                    && c_res == Check::Unsafe
                    && self.is_map_param_passthrough(cons, src_text)
                {
                    return Check::Safe;
                }
                c_res.and(a_res)
            }
            "binary_expression" => {
                let (Some(lhs), Some(op_n), Some(rhs)) = (
                    n.child_by_field_name("left"),
                    n.child_by_field_name("operator"),
                    n.child_by_field_name("right"),
                ) else {
                    return Check::Unsafe;
                };
                match node_text(op_n, src_text).trim() {
                    "||" | "??" | "+" => self
                        .expr_check(lhs, src_text, props, depth + 1)
                        .and(self.expr_check(rhs, src_text, props, depth + 1)),
                    "&&" => self.expr_check(rhs, src_text, props, depth + 1),
                    _ => Check::Unsafe,
                }
            }
            "array" => {
                let mut c = n.walk();
                let elems: Vec<Node<'_>> = n.named_children(&mut c).collect();
                if elems.is_empty() {
                    return Check::Safe;
                }
                let mut acc = Check::Cycle;
                for e in elems {
                    acc = acc.and(self.expr_check(e, src_text, props, depth + 1));
                    if acc == Check::Unsafe {
                        return Check::Unsafe;
                    }
                }
                acc
            }
            "object" => self.eval_object_literal(n, src_text, props, depth),
            "new_expression" => self.eval_new_expr(n, src_text, props, depth),
            "call_expression" => self.eval_call_expr(n, src_text, props, depth),
            "subscript_expression" => {
                let Some(obj) = n.child_by_field_name("object") else {
                    return Check::Unsafe;
                };
                self.expr_check(obj, src_text, props, depth + 1)
            }
            "member_expression" => self.eval_member_expr(n, src_text, props, depth),
            "identifier" => {
                let name = node_text(n, src_text).trim();
                self.eval_ident(name, n.start_byte(), src_text, props, depth)
            }
            _ => Check::Unsafe,
        }
    }

    fn is_map_param_passthrough(&self, n: Node<'_>, src_text: &str) -> bool {
        let u = unwrap_transparent(n);
        if u.kind() != "identifier" || src_text.as_ptr() != self.script.as_ptr() {
            return false;
        }
        let name = node_text(u, src_text).trim();
        self.find_map_param_origin(name, u.start_byte()).is_some()
    }

    fn eval_object_literal(
        &mut self,
        obj: Node<'_>,
        src_text: &str,
        props: &[&str],
        depth: u8,
    ) -> Check {
        let Some((&target, rest)) = props.split_first() else {
            return Check::Unsafe;
        };
        let mut c = obj.walk();
        let mut saw_computed = false;
        let mut computed_acc = Check::Cycle;
        for ch in obj.named_children(&mut c) {
            match ch.kind() {
                "pair" => {
                    let (Some(k), Some(v)) = (
                        ch.child_by_field_name("key"),
                        ch.child_by_field_name("value"),
                    ) else {
                        continue;
                    };
                    if k.kind() == "computed_property_name" {
                        saw_computed = true;
                        let inner_v = unwrap_transparent(v);
                        if inner_v.kind() == "object" {
                            if !object_has_prop(inner_v, src_text, target) {
                                continue;
                            }
                            computed_acc = computed_acc.and(self.eval_object_literal(
                                inner_v,
                                src_text,
                                props,
                                depth + 1,
                            ));
                        } else {
                            computed_acc = computed_acc.and(self.expr_check(
                                inner_v,
                                src_text,
                                props,
                                depth + 1,
                            ));
                        }
                    } else if unquote(node_text(k, src_text)) == target {
                        return self.expr_check(v, src_text, rest, depth + 1);
                    }
                }
                "shorthand_property_identifier" => {
                    let kname = node_text(ch, src_text).trim();
                    if kname == target {
                        return self.eval_ident(kname, ch.start_byte(), src_text, rest, depth + 1);
                    }
                }
                _ => {}
            }
        }
        if saw_computed {
            computed_acc
        } else {
            Check::Unsafe
        }
    }

    fn eval_new_expr(&mut self, n: Node<'_>, src_text: &str, props: &[&str], depth: u8) -> Check {
        let ctor = n
            .child_by_field_name("constructor")
            .map(|c| node_text(c, src_text).trim())
            .unwrap_or("");
        if ctor == "Map" {
            let Some(args) = n.child_by_field_name("arguments") else {
                return Check::Safe;
            };
            let Some(first) = args.named_child(0) else {
                return Check::Safe;
            };
            return self.eval_map_entries_expr(first, src_text, props, depth + 1);
        }
        Check::Unsafe
    }

    fn eval_map_entries_expr(
        &mut self,
        n: Node<'_>,
        src_text: &str,
        props: &[&str],
        depth: u8,
    ) -> Check {
        let n = unwrap_transparent(n);
        if n.kind() == "call_expression" {
            if let Some(func) = n.child_by_field_name("function") {
                if func.kind() == "member_expression"
                    && func
                        .child_by_field_name("property")
                        .map(|p| node_text(p, src_text).trim())
                        == Some("map")
                {
                    if let Some(cb) = n
                        .child_by_field_name("arguments")
                        .and_then(|a| a.named_child(0))
                    {
                        return self.eval_fn_returns_tuple_val(cb, src_text, props, depth + 1);
                    }
                }
            }
        }
        Check::Unsafe
    }

    fn eval_fn_returns_tuple_val(
        &mut self,
        fn_node: Node<'_>,
        src_text: &str,
        props: &[&str],
        depth: u8,
    ) -> Check {
        let rets = collect_fn_return_exprs(fn_node);
        if rets.is_empty() {
            return Check::Unsafe;
        }
        let mut acc = Check::Cycle;
        for r in rets {
            let r = unwrap_transparent(r);
            if r.kind() == "array" {
                let res = r.named_child(1).map_or(Check::Unsafe, |v| {
                    self.expr_check(v, src_text, props, depth + 1)
                });
                acc = acc.and(res);
                if acc == Check::Unsafe {
                    return Check::Unsafe;
                }
            } else {
                return Check::Unsafe;
            }
        }
        acc
    }

    fn eval_call_expr(
        &mut self,
        call: Node<'_>,
        src_text: &str,
        props: &[&str],
        depth: u8,
    ) -> Check {
        let Some(func) = call.child_by_field_name("function") else {
            return Check::Unsafe;
        };
        let args = call.child_by_field_name("arguments");
        let callee_raw = node_text(func, src_text).trim();

        // 1. Svelte runes & untrack
        if callee_raw == "$derived" {
            return args
                .and_then(|a| a.named_child(0))
                .map_or(Check::Unsafe, |arg| {
                    self.expr_check(arg, src_text, props, depth + 1)
                });
        }
        if callee_raw == "$derived.by" || callee_raw == "untrack" {
            let Some(cb) = args.and_then(|a| a.named_child(0)) else {
                return Check::Unsafe;
            };
            return self.eval_fn_returns(cb, src_text, props, depth + 1);
        }
        // `String(v)` where `v` is primitive-guarded (number/boolean/null)
        if callee_raw == "String" {
            if let Some(arg0) = args.and_then(|a| a.named_child(0)) {
                return self.expr_check(arg0, src_text, &[], depth + 1);
            }
        }

        // 2. Member call: `(await import('...')).fn(...)`, collection ops, class/module methods
        if func.kind() == "member_expression" {
            if let (Some(obj), Some(p)) = (
                func.child_by_field_name("object"),
                func.child_by_field_name("property"),
            ) {
                let inner_obj = unwrap_transparent(obj);
                let method = node_text(p, src_text).trim();
                if let Some(mod_spec) = extract_dynamic_import_spec(inner_obj, src_text) {
                    return Check::from_bool(self.module_spec_sanitizes(&mod_spec, method));
                }

                // 3. Collection / array / map transformations
                match method {
                    "map" | "flatMap" => {
                        if let Some(cb) = args.and_then(|a| a.named_child(0)) {
                            let res = self.eval_fn_returns(cb, src_text, props, depth + 1);
                            if res != Check::Unsafe {
                                return res;
                            }
                            if props.is_empty() {
                                return self.expr_check(obj, src_text, &[], depth + 1);
                            }
                        }
                        return Check::Unsafe;
                    }
                    "slice" | "filter" | "concat" | "at" | "join" | "trim" | "replace"
                    | "replaceAll" => {
                        return self.expr_check(obj, src_text, props, depth + 1);
                    }
                    "get" | "parts" | "finish" => {
                        let r = self.expr_check(obj, src_text, props, depth + 1);
                        if r != Check::Unsafe {
                            return r;
                        }
                        if method == "finish" {
                            if let Some(arg1) = args.and_then(|a| a.named_child(1)) {
                                let a1 = self.expr_check(arg1, src_text, &[], depth + 1);
                                if a1 != Check::Unsafe {
                                    return a1.and(r);
                                }
                            }
                        }
                    }
                    _ => {}
                }

                // 4. Class instance / prop type / dynamic module namespace / factory object method call
                if obj.kind() == "identifier" {
                    let obj_name = node_text(obj, src_text).trim();
                    if let Some(cls) = self
                        .model
                        .ctor_types
                        .get(obj_name)
                        .or_else(|| self.model.prop_types.get(obj_name))
                        .cloned()
                    {
                        if self.symbol_in_script_sanitizes(&cls) {
                            return Check::Safe;
                        }
                    }
                    if let Some(spec) = self.model.imports.get(obj_name).cloned() {
                        if (spec.orig_name.is_empty() || spec.orig_name == obj_name)
                            && self.module_spec_sanitizes(&spec.module, method)
                        {
                            return Check::Safe;
                        }
                    }
                    if self.symbol_in_script_sanitizes(obj_name) {
                        return Check::Safe;
                    }
                    // Factory instance: `const tileMemo = createTilePreviewMemo(); tileMemo.catalog(...)`
                    let factory_res = self.expr_check(obj, src_text, &[], depth + 1);
                    if factory_res != Check::Unsafe {
                        return factory_res;
                    }
                }
            }
        }

        // 5. Direct / imported sanitizer call
        if self.call_is_direct_sanitizer(callee_raw) {
            return Check::Safe;
        }
        if func.kind() == "identifier" {
            let fname = node_text(func, src_text).trim();
            if self.symbol_in_script_sanitizes(fname) {
                return Check::Safe;
            }
            // 6. Local function defined in `<script>` (with call-site argument → parameter binding)
            if let Some(&fn_node) = self.model.local_fns.get(fname) {
                if self.visiting_fns.insert(fname.to_owned()) {
                    let prev_len = self.fn_param_bindings.len();
                    if src_text.as_ptr() == self.script.as_ptr() {
                        if let Some(args_n) = args {
                            let params = fn_param_nodes(fn_node);
                            let mut ac = args_n.walk();
                            let arg_nodes: Vec<Node<'_>> = args_n.named_children(&mut ac).collect();
                            for (p, a) in params.into_iter().zip(arg_nodes) {
                                if p.kind() == "identifier" {
                                    // Safety: `src_text` is `self.script`, so `a` has lifetime `'a`.
                                    let p_name = node_text(p, self.script).trim().to_owned();
                                    if !p_name.is_empty() {
                                        // Find matching node with lifetime `'a` in script tree via byte range
                                        if let Some(script_arg) = find_node_at_span(
                                            fn_node.parent().map_or(fn_node, root_of),
                                            a.start_byte(),
                                            a.end_byte(),
                                        ) {
                                            self.fn_param_bindings.push((p_name, script_arg));
                                        }
                                    }
                                }
                            }
                        }
                    }
                    let res = self.eval_fn_returns(fn_node, self.script, props, depth + 1);
                    self.fn_param_bindings.truncate(prev_len);
                    self.visiting_fns.remove(fname);
                    if res != Check::Unsafe {
                        return res;
                    }
                } else {
                    return Check::Cycle;
                }
            }
            // 6b. Destructured factory function
            if let Some(writes) = self.model.var_writes.get(fname) {
                if !writes.is_empty() {
                    let key = (fname.to_owned(), Vec::new());
                    if self.visiting_vars.insert(key.clone()) {
                        let res = self.eval_script_var(fname, &[], depth + 1);
                        self.visiting_vars.remove(&key);
                        if res != Check::Unsafe {
                            return res;
                        }
                    }
                }
            }
            // 7. Callback-factory call (`streamingBlocksRenderer((b) => renderChatMarkdown(b))`)
            if let Some(args_n) = args {
                let mut ac = args_n.walk();
                for arg in args_n.named_children(&mut ac) {
                    if matches!(arg.kind(), "arrow_function" | "function_expression")
                        && self.is_non_raw_html_helper(fname)
                    {
                        let r = self.eval_fn_returns(arg, src_text, props, depth + 1);
                        if r != Check::Unsafe {
                            return r;
                        }
                    }
                }
            }
            // 8. Safe post-processor wrapping an already-sanitized first argument
            if let Some(arg0) = args.and_then(|a| a.named_child(0)) {
                if self.is_non_raw_html_helper(fname) {
                    let r = self.expr_check(arg0, src_text, props, depth + 1);
                    if r != Check::Unsafe {
                        return r;
                    }
                    if !props.is_empty() {
                        let r2 = self.expr_check(arg0, src_text, &[], depth + 1);
                        if r2 != Check::Unsafe {
                            return r2;
                        }
                    }
                }
            }
        }
        Check::Unsafe
    }

    fn eval_member_expr(
        &mut self,
        node: Node<'_>,
        src_text: &str,
        outer_props: &[&str],
        depth: u8,
    ) -> Check {
        let (Some(obj), Some(p)) = (
            node.child_by_field_name("object"),
            node.child_by_field_name("property"),
        ) else {
            return Check::Unsafe;
        };
        let prop_name = node_text(p, src_text).trim();

        if obj.kind() == "identifier" {
            let oname = node_text(obj, src_text).trim();
            if src_text.as_ptr() == self.script.as_ptr() {
                if let Some(promised) = self.find_then_param_origin(oname, obj.start_byte()) {
                    let r = self.expr_check(promised, self.script, &[], depth + 1);
                    if r != Check::Unsafe {
                        return r;
                    }
                }
            }
            if outer_props.is_empty() && self.prop_member_sanitized_in_module(oname, prop_name) {
                return Check::Safe;
            }
        }

        let mut nested: Vec<&str> = Vec::with_capacity(1 + outer_props.len());
        nested.push(prop_name);
        nested.extend_from_slice(outer_props);
        let r1 = self.expr_check(obj, src_text, &nested, depth + 1);
        if r1 != Check::Unsafe {
            return r1;
        }
        if outer_props.is_empty() {
            let r2 = self.expr_check(obj, src_text, &[], depth + 1);
            if r2 != Check::Unsafe {
                return r2;
            }
        }
        Check::Unsafe
    }

    fn eval_ident(
        &mut self,
        name: &str,
        byte_pos: usize,
        src_text: &str,
        props: &[&str],
        depth: u8,
    ) -> Check {
        if name.is_empty() {
            return Check::Unsafe;
        }
        // 0. Check primitive-type guard (`typeof v === 'number' || typeof v === 'boolean'`)
        if src_text.as_ptr() == self.script.as_ptr()
            && self
                .model
                .prim_guarded
                .iter()
                .any(|(s, e, id)| id == name && byte_pos >= *s && byte_pos <= *e)
        {
            return Check::Safe;
        }
        // 0b. Check active local-function parameter binding (`enforceByteBudget(entries)` -> `parsed.entries`)
        if src_text.as_ptr() == self.script.as_ptr() {
            if let Some(&arg_node) = self
                .fn_param_bindings
                .iter()
                .rev()
                .find(|(p, _)| p == name)
                .map(|(_, a)| a)
            {
                let r = self.expr_check(arg_node, self.script, props, depth + 1);
                if r != Check::Unsafe {
                    return r;
                }
            }
        }
        // 1. Check enclosing `{#each coll as name}` loop variable
        if let Some((_, coll)) = self.each_bindings.iter().rev().find(|(v, _)| v == name) {
            let wrapped = format!("({coll});");
            if let Some(tree) = parse_poly(PolyLang::TypeScript, &wrapped) {
                if let Some(ce) = first_expr_in_wrapper(tree.root_node()) {
                    let r = self.expr_check(ce, &wrapped, props, depth + 1);
                    if r != Check::Unsafe {
                        return r;
                    }
                }
            }
        }

        // 2. Check `.then(({ svg }) => ...)` and `.map((html, i) => ...)` parameters
        if src_text.as_ptr() == self.script.as_ptr() {
            if let Some(promised) = self.find_then_param_origin(name, byte_pos) {
                let r = self.expr_check(promised, self.script, &[], depth + 1);
                if r != Check::Unsafe {
                    return r;
                }
            }
            if let Some(map_recv) = self.find_map_param_origin(name, byte_pos) {
                let r = self.expr_check(map_recv, self.script, props, depth + 1);
                if r != Check::Unsafe {
                    return r;
                }
            }
        }

        // 3. Imported sanitizer function aliased to a local variable (`const esc = escapeHtml; esc(x)`)
        if self.symbol_in_script_sanitizes(name) {
            return Check::Safe;
        }

        // 4. Never blindly trust Svelte component props (`export let`, `$props()`)
        if self.model.prop_names.contains(name) {
            return Check::from_bool(
                props
                    .last()
                    .is_some_and(|p| self.prop_member_sanitized_in_module(name, p)),
            );
        }

        // 4. Trace ALL writes to `name` in `<script>` with coinductive cycle handling
        let key = (
            name.to_owned(),
            props.iter().map(|s| (*s).to_owned()).collect(),
        );
        if !self.visiting_vars.insert(key.clone()) {
            return Check::Cycle;
        }
        let ok = self.eval_script_var(name, props, depth);
        self.visiting_vars.remove(&key);
        ok
    }

    fn eval_script_var(&mut self, name: &str, props: &[&str], depth: u8) -> Check {
        let writes = self
            .model
            .var_writes
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let coll_writes = self
            .model
            .collection_writes
            .get(name)
            .map(Vec::as_slice)
            .unwrap_or(&[]);

        let active_guard = self.tag_guard.filter(|g| g.var == name);

        let mut safe_count = 0usize;
        let mut saw_cycle = false;
        for &w in writes {
            if is_empty_reset_node(w.rhs, self.script) {
                continue;
            }
            if let Some(tg) = active_guard {
                if write_excluded_by_tag_guard(w, tg, self.script) {
                    continue;
                }
            }
            if let Some(&first_prop) = props.first() {
                if is_loading_or_error_record_write(w.rhs, self.script, first_prop) {
                    continue;
                }
                // An object literal arm that does not define `first_prop` (e.g. `{ kind: 'link', url }`)
                // leaves `var.<first_prop>` undefined — it cannot inject unsanitized HTML into that prop.
                let ur = unwrap_transparent(w.rhs);
                if ur.kind() == "object"
                    && !object_has_prop(ur, self.script, first_prop)
                    && !object_has_computed_or_spread(ur)
                {
                    continue;
                }
            }
            if is_self_reference(w.rhs, self.script, name) {
                saw_cycle = true;
                continue;
            }
            match self.expr_check(w.rhs, self.script, props, depth + 1) {
                Check::Safe => safe_count += 1,
                Check::Cycle => saw_cycle = true,
                Check::Unsafe => return Check::Unsafe,
            }
        }
        for &cw in coll_writes {
            if is_empty_reset_node(cw, self.script) {
                continue;
            }
            match self.expr_check(cw, self.script, props, depth + 1) {
                Check::Safe => safe_count += 1,
                Check::Cycle => saw_cycle = true,
                Check::Unsafe => return Check::Unsafe,
            }
        }
        if safe_count > 0 {
            Check::Safe
        } else if saw_cycle {
            Check::Cycle
        } else {
            Check::Unsafe
        }
    }

    fn eval_fn_returns(
        &mut self,
        fn_node: Node<'_>,
        src_text: &str,
        props: &[&str],
        depth: u8,
    ) -> Check {
        let rets = collect_fn_return_exprs(fn_node);
        let mut safe_count = 0usize;
        let mut saw_cycle = false;
        for r in rets {
            if is_empty_reset_node(r, src_text) {
                continue;
            }
            match self.expr_check(r, src_text, props, depth + 1) {
                Check::Safe => safe_count += 1,
                Check::Cycle => saw_cycle = true,
                Check::Unsafe => return Check::Unsafe,
            }
        }
        if safe_count > 0 {
            Check::Safe
        } else if saw_cycle {
            Check::Cycle
        } else {
            Check::Unsafe
        }
    }

    fn find_then_param_origin(&self, name: &str, byte_pos: usize) -> Option<Node<'a>> {
        self.model
            .then_params
            .iter()
            .rev()
            .find(|(s, e, p, _)| p == name && byte_pos >= *s && byte_pos <= *e)
            .map(|(_, _, _, origin)| *origin)
    }

    fn find_map_param_origin(&self, name: &str, byte_pos: usize) -> Option<Node<'a>> {
        self.model
            .map_params
            .iter()
            .rev()
            .find(|(s, e, p, _)| p == name && byte_pos >= *s && byte_pos <= *e)
            .map(|(_, _, _, origin)| *origin)
    }

    fn call_is_direct_sanitizer(&self, callee: &str) -> bool {
        let low = callee.to_ascii_lowercase();
        if low.contains("unsanitized") || low.contains("unescape") {
            return false;
        }
        let leaf = low.rsplit('.').next().unwrap_or(&low);
        if matches!(
            leaf,
            "sanitizehtml"
                | "sanitizetrustedhtml"
                | "sanitizerichtext"
                | "sanitizerichtexttrusted"
                | "sanitizemarkup"
                | "sanitizesvg"
        ) {
            return true;
        }
        [
            "dompurify.sanitize",
            "purify.sanitize",
            "sanitizehtml",
            "sanitizesvg",
            "escapehtml",
            "eschtml",
            "escapexml",
            "escapeattr",
            "he.encode",
            "hljs.highlight",
            "prism.highlight",
            "shiki.codetohtml",
        ]
        .iter()
        .any(|p| low.ends_with(p))
    }

    fn symbol_in_script_sanitizes(&mut self, sym: &str) -> bool {
        if sym.to_ascii_lowercase().contains("unsanitized") {
            return false;
        }
        if let Some(spec) = self.model.imports.get(sym).cloned() {
            return self.module_spec_sanitizes(&spec.module, &spec.orig_name);
        }
        false
    }

    fn module_spec_sanitizes(&mut self, mod_spec: &str, orig_sym: &str) -> bool {
        if orig_sym.to_ascii_lowercase().contains("unsanitized") {
            return false;
        }
        let Some(target_path) = resolve_local_ts_path(self.src.root, self.path, mod_spec) else {
            return false;
        };
        module_symbol_sanitizes(self.src, &target_path, orig_sym, 0)
    }

    /// True if `sym` is a local/imported helper that transforms HTML/arrays without calling
    /// raw unsanitized markdown/HTML parsers (e.g. `markWords`, `splitAfterTitle`, `fillBodyImages`).
    fn is_non_raw_html_helper(&mut self, sym: &str) -> bool {
        if sym.to_ascii_lowercase().contains("unsanitized") {
            return false;
        }
        if let Some(&fn_node) = self.model.local_fns.get(sym) {
            let txt = node_text(fn_node, self.script);
            return !has_raw_markdown_call(txt);
        }
        if let Some(spec) = self.model.imports.get(sym).cloned() {
            if let Some(target_path) = resolve_local_ts_path(self.src.root, self.path, &spec.module)
            {
                let text = self.src.lines(&target_path).join("\n");
                return !has_raw_markdown_call(&text);
            }
        }
        false
    }

    /// Sound local-module prop verification for typed discriminated-union props like
    /// `LogRow.svelte` (`let { row }: Props = $props()`, `import type { Row } from './logRows'`).
    /// Never fires for primitive types (`string`, `any`, `PageData`, etc.) or external modules.
    fn prop_member_sanitized_in_module(&mut self, var: &str, prop: &str) -> bool {
        // Resolve `b` in `{@const b = row.body}` -> `row`
        let prop_var = if self.model.prop_names.contains(var) {
            var.to_owned()
        } else if let Some(writes) = self.model.var_writes.get(var) {
            if writes.len() == 1 && writes[0].rhs.kind() == "member_expression" {
                writes[0]
                    .rhs
                    .child_by_field_name("object")
                    .filter(|o| o.kind() == "identifier")
                    .map(|o| node_text(o, self.script).trim().to_owned())
                    .filter(|o| self.model.prop_names.contains(o))
                    .unwrap_or_default()
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        if prop_var.is_empty() {
            return false;
        }
        let Some(ty_name) = self.model.prop_types.get(&prop_var) else {
            return false;
        };
        // Reject framework page-data / untyped props
        if matches!(
            ty_name.as_str(),
            "PageData" | "LayoutData" | "ActionData" | "Record" | "Object" | "String"
        ) {
            return false;
        }
        let Some(import_spec) = self.model.imports.get(ty_name) else {
            return false;
        };
        if !import_spec.module.starts_with("./") {
            return false;
        }
        let Some(types_file) = resolve_local_ts_path(self.src.root, self.path, &import_spec.module)
        else {
            return false;
        };
        let Some(mod_dir) = Path::new(&types_file).parent() else {
            return false;
        };
        let abs_dir = self.src.root.join(mod_dir);
        let mut ts_files = Vec::new();
        collect_local_ts_files(&abs_dir, self.src.root, 2, &mut ts_files);
        if ts_files.is_empty() {
            return false;
        }
        let mut saw_producer = false;
        for rel in ts_files {
            if rel == types_file {
                continue;
            }
            let text = self.src.lines(&rel).join("\n");
            if !text.contains("html:") {
                continue;
            }
            let Some(tree) = parse_poly(PolyLang::TypeScript, &text) else {
                return false;
            };
            let pairs = collect_object_prop_values(tree.root_node(), &text, prop);
            if pairs.is_empty() {
                continue;
            }
            let m = ScriptModel::build(&text, &tree);
            for val_node in pairs {
                if matches!(val_node.kind(), "true" | "false" | "null" | "undefined") {
                    continue;
                }
                saw_producer = true;
                let mut sub = EvalCtx {
                    src: self.src,
                    path: &rel,
                    script: &text,
                    model: &m,
                    each_bindings: &[],
                    tag_guard: None,
                    visiting_vars: HashSet::new(),
                    visiting_fns: HashSet::new(),
                    fn_param_bindings: Vec::new(),
                };
                if sub.expr_check(val_node, &text, &[], 0) != Check::Safe {
                    return false;
                }
            }
        }
        saw_producer
    }
}

// ---------------------------------------------------------------------------
// Cross-file transitive AST sanitizer prover for `.ts` / `.js` modules
// ---------------------------------------------------------------------------

fn module_symbol_sanitizes(
    src: &mut Sources<'_>,
    target_path: &str,
    orig_sym: &str,
    depth: u8,
) -> bool {
    if depth > 4 || orig_sym.to_ascii_lowercase().contains("unsanitized") {
        return false;
    }
    let cache_key = (target_path.to_owned(), orig_sym.to_owned());
    if let Some(&cached) = src.html_sanitizer_cache.get(&cache_key) {
        return cached;
    }
    // Insert `false` first to break recursion cycles.
    src.html_sanitizer_cache.insert(cache_key.clone(), false);

    let text = src.lines(target_path).join("\n");
    let result = parse_poly(PolyLang::TypeScript, &text)
        .is_some_and(|tree| check_module_symbol(src, target_path, &text, &tree, orig_sym, depth));
    src.html_sanitizer_cache.insert(cache_key, result);
    result
}

fn check_module_symbol(
    src: &mut Sources<'_>,
    target_path: &str,
    text: &str,
    tree: &Tree,
    orig_sym: &str,
    depth: u8,
) -> bool {
    let model = ScriptModel::build(text, tree);

    // 0. Handle `export { foo } from './bar'` re-exports
    if let Some((re_mod, re_orig)) = find_reexport(tree.root_node(), text, orig_sym) {
        if let Some(re_path) = resolve_local_ts_path(src.root, target_path, &re_mod) {
            return module_symbol_sanitizes(src, &re_path, &re_orig, depth + 1);
        }
    }

    // 1. Find the AST node defining `orig_sym` (function, const, class, or getter-cache pair)
    let def_node = find_symbol_def(tree.root_node(), text, orig_sym);
    let scope_text = def_node.map(|n| node_text(n, text)).unwrap_or(text);

    // 2. Direct structural sanitizer primitive inside `orig_sym`
    if has_structural_sanitizer_primitive(scope_text) {
        return true;
    }

    // 3. Check if `orig_sym` is an alias of an imported symbol (`export const esc = escapeHtml`)
    if let Some(def) = def_node {
        if def.kind() == "variable_declarator" {
            if let Some(val) = def.child_by_field_name("value") {
                if val.kind() == "identifier" {
                    let rhs_name = node_text(val, text).trim();
                    if let Some(spec) = model.imports.get(rhs_name) {
                        if let Some(p) = resolve_local_ts_path(src.root, target_path, &spec.module)
                        {
                            return module_symbol_sanitizes(src, &p, &spec.orig_name, depth + 1);
                        }
                    }
                }
            }
        }
    }

    // 4. Collect every identifier called inside `def_node` (or the whole module if not found)
    let mut visited_local = HashSet::new();
    visited_local.insert(orig_sym.to_owned());
    let mut worklist: Vec<Node<'_>> = def_node.into_iter().collect();
    if worklist.is_empty() {
        worklist.push(tree.root_node());
    }

    let mut saw_raw_md = false;
    while let Some(cur) = worklist.pop() {
        let cur_text = node_text(cur, text);
        if has_structural_sanitizer_primitive(cur_text) {
            return true;
        }
        if has_raw_markdown_call(cur_text) {
            saw_raw_md = true;
        }
        let mut called_syms = Vec::new();
        collect_called_and_referenced_idents(cur, text, &mut called_syms);
        for sym in called_syms {
            if sym.to_ascii_lowercase().contains("unsanitized") {
                continue;
            }
            if let Some(spec) = model.imports.get(&sym) {
                if let Some(next_path) = resolve_local_ts_path(src.root, target_path, &spec.module)
                {
                    if module_symbol_sanitizes(src, &next_path, &spec.orig_name, depth + 1) {
                        return true;
                    }
                }
            }
            if visited_local.insert(sym.clone()) {
                if let Some(local_def) = find_symbol_def(tree.root_node(), text, &sym) {
                    worklist.push(local_def);
                }
            }
        }
    }

    // 5. Module-level getter paired with module-level sanitizer cache (`getCachedNoteHtml` / `cacheNoteHtml`):
    //    only when the module has NO raw unsanitized markdown and DOES sanitize/cache HTML.
    if !saw_raw_md && orig_sym.to_ascii_lowercase().contains("cached") {
        let has_cache_writer = text.contains("cacheNoteHtml")
            || text.contains("sanitizeHtml(")
            || text.contains("renderNote(");
        if has_cache_writer {
            return true;
        }
    }

    // 6. Pure lookup into compile-time constant string-literal tables (e.g. `iconMarkup(name)`
    //    returning `ICONS[name]` or lazily loaded `MORE_ICONS[name]` where every table value is a
    //    static string literal without `<script`).
    if !saw_raw_md {
        if let Some(def) = def_node {
            if returns_only_static_string_table_lookup(src, target_path, text, tree, &model, def) {
                return true;
            }
        }
    }

    false
}

fn returns_only_static_string_table_lookup(
    src: &mut Sources<'_>,
    target_path: &str,
    text: &str,
    tree: &Tree,
    model: &ScriptModel<'_>,
    def_node: Node<'_>,
) -> bool {
    let rets = collect_fn_return_exprs(def_node);
    if rets.is_empty() {
        return false;
    }
    let mut saw_lookup = false;
    for r in rets {
        if !expr_is_static_table_lookup_or_empty(src, target_path, text, tree, model, r, 0) {
            return false;
        }
        if unwrap_transparent(r).kind() != "string" {
            saw_lookup = true;
        }
    }
    saw_lookup
}

fn expr_is_static_table_lookup_or_empty(
    src: &mut Sources<'_>,
    target_path: &str,
    text: &str,
    tree: &Tree,
    model: &ScriptModel<'_>,
    node: Node<'_>,
    depth: u8,
) -> bool {
    if depth > 8 {
        return false;
    }
    let n = unwrap_transparent(node);
    match n.kind() {
        "string" => !unquote(node_text(n, text))
            .to_ascii_lowercase()
            .contains("<script"),
        "binary_expression" => {
            let Some(op) = n.child_by_field_name("operator") else {
                return false;
            };
            if !matches!(node_text(op, text).trim(), "??" | "||") {
                return false;
            }
            n.child_by_field_name("left").is_some_and(|l| {
                expr_is_static_table_lookup_or_empty(
                    src,
                    target_path,
                    text,
                    tree,
                    model,
                    l,
                    depth + 1,
                )
            }) && n.child_by_field_name("right").is_some_and(|r| {
                expr_is_static_table_lookup_or_empty(
                    src,
                    target_path,
                    text,
                    tree,
                    model,
                    r,
                    depth + 1,
                )
            })
        }
        "subscript_expression" => {
            let Some(obj) = n.child_by_field_name("object") else {
                return false;
            };
            table_expr_is_const_string_map(src, target_path, text, tree, model, obj, depth + 1)
        }
        "identifier" => {
            let name = node_text(n, text).trim();
            if let Some(writes) = model.var_writes.get(name) {
                !writes.is_empty()
                    && writes.iter().all(|w| {
                        expr_is_static_table_lookup_or_empty(
                            src,
                            target_path,
                            text,
                            tree,
                            model,
                            w.rhs,
                            depth + 1,
                        )
                    })
            } else {
                false
            }
        }
        _ => false,
    }
}

fn table_expr_is_const_string_map(
    src: &mut Sources<'_>,
    target_path: &str,
    text: &str,
    tree: &Tree,
    model: &ScriptModel<'_>,
    node: Node<'_>,
    depth: u8,
) -> bool {
    if depth > 6 {
        return false;
    }
    let n = unwrap_transparent(node);
    match n.kind() {
        "object" => object_values_are_static_safe_strings(n, text),
        "identifier" => {
            let name = node_text(n, text).trim();
            if let Some(spec) = model.imports.get(name) {
                if let Some(mod_path) = resolve_local_ts_path(src.root, target_path, &spec.module) {
                    return module_export_is_const_string_map(src, &mod_path, &spec.orig_name);
                }
            }
            if let Some(def) = find_symbol_def(tree.root_node(), text, name) {
                if def.kind() == "variable_declarator" {
                    if let Some(val) = def.child_by_field_name("value") {
                        return table_expr_is_const_string_map(
                            src,
                            target_path,
                            text,
                            tree,
                            model,
                            val,
                            depth + 1,
                        );
                    }
                }
            }
            false
        }
        "member_expression" => {
            // Handle lazy-loaded `$state<{ icons: Record<string, string> | null }>` assigned from
            // `import('./icons-more').then((module) => { more.icons = module.MORE_ICONS; })`.
            let full = node_text(n, text).trim();
            let mut assigned_any = false;
            let mut stack = vec![tree.root_node()];
            while let Some(cur) = stack.pop() {
                if cur.kind() == "assignment_expression" {
                    if let (Some(lhs), Some(rhs)) = (
                        cur.child_by_field_name("left"),
                        cur.child_by_field_name("right"),
                    ) {
                        if node_text(lhs, text).trim() == full {
                            let ur = unwrap_transparent(rhs);
                            if ur.kind() == "null" {
                                continue;
                            }
                            if ur.kind() == "member_expression" {
                                if let (Some(mo), Some(mp)) = (
                                    ur.child_by_field_name("object"),
                                    ur.child_by_field_name("property"),
                                ) {
                                    let oname = node_text(mo, text).trim();
                                    let pname = node_text(mp, text).trim();
                                    if let Some(spec) = model.imports.get(oname) {
                                        if let Some(mod_path) = resolve_local_ts_path(
                                            src.root,
                                            target_path,
                                            &spec.module,
                                        ) {
                                            if module_export_is_const_string_map(
                                                src, &mod_path, pname,
                                            ) {
                                                assigned_any = true;
                                                continue;
                                            }
                                        }
                                    }
                                }
                            }
                            return false;
                        }
                    }
                }
                let mut c = cur.walk();
                for ch in cur.named_children(&mut c) {
                    stack.push(ch);
                }
            }
            assigned_any
        }
        _ => false,
    }
}

fn module_export_is_const_string_map(src: &mut Sources<'_>, path: &str, sym: &str) -> bool {
    let text = src.lines(path).join("\n");
    let Some(tree) = parse_poly(PolyLang::TypeScript, &text) else {
        return false;
    };
    let Some(def) = find_symbol_def(tree.root_node(), &text, sym) else {
        return false;
    };
    if def.kind() != "variable_declarator" {
        return false;
    }
    let Some(val) = def.child_by_field_name("value") else {
        return false;
    };
    let u = unwrap_transparent(val);
    u.kind() == "object" && object_values_are_static_safe_strings(u, &text)
}

fn object_values_are_static_safe_strings(obj: Node<'_>, src: &str) -> bool {
    let mut c = obj.walk();
    let mut count = 0usize;
    for ch in obj.named_children(&mut c) {
        if ch.kind() == "comment" {
            continue;
        }
        if ch.kind() != "pair" {
            return false;
        }
        let Some(val) = ch.child_by_field_name("value") else {
            return false;
        };
        let u = unwrap_transparent(val);
        let ok = match u.kind() {
            "string" => !unquote(node_text(u, src))
                .to_ascii_lowercase()
                .contains("<script"),
            "template_string" => {
                let t = node_text(u, src);
                !t.contains("${") && !t.to_ascii_lowercase().contains("<script")
            }
            _ => false,
        };
        if !ok {
            return false;
        }
        count += 1;
    }
    count > 0
}

fn has_structural_sanitizer_primitive(text: &str) -> bool {
    const DIRECT: &[&str] = &[
        "DOMPurify.sanitize(",
        "purify.sanitize(",
        "new DOMParser(",
        "DOMParser(",
        "hljs.highlight(",
        "hljs.highlightAuto(",
        "Prism.highlight(",
        "shiki.codeToHtml(",
        "he.encode(",
    ];
    if DIRECT.iter().any(|p| text.contains(p)) {
        return true;
    }
    // Paired `.replace(/&/g, ...)` + `.replace(/</g, ...)`
    if text.contains(".replace(/&/g") && text.contains(".replace(/</g") {
        return true;
    }
    // Single-pass HTML entity escaper like `.replace(/[&<>"']/g, ...)`
    if let Some(pos) = text.find(".replace(/[") {
        let rest = &text[pos + ".replace(/[".len()..];
        if let Some(end) = rest.find("]/g") {
            let cls = &rest[..end];
            if cls.contains('&') && cls.contains('<') {
                return true;
            }
        }
    }
    false
}

fn has_raw_markdown_call(text: &str) -> bool {
    ["marked(", "marked.parse(", "markdownIt", "showdown"]
        .iter()
        .any(|w| text.contains(w))
}

fn find_reexport(root: Node<'_>, src: &str, sym: &str) -> Option<(String, String)> {
    let mut c = root.walk();
    for ch in root.named_children(&mut c) {
        if ch.kind() != "export_statement" {
            continue;
        }
        let Some(source_n) = ch.child_by_field_name("source") else {
            continue;
        };
        let module = unquote(node_text(source_n, src));
        let mut ec = ch.walk();
        for item in ch.named_children(&mut ec) {
            if item.kind() == "export_clause" {
                let mut sc = item.walk();
                for spec in item.named_children(&mut sc) {
                    if spec.kind() == "export_specifier" {
                        let orig = spec
                            .child_by_field_name("name")
                            .map(|n| node_text(n, src).trim())
                            .unwrap_or("");
                        let alias = spec
                            .child_by_field_name("alias")
                            .map(|n| node_text(n, src).trim())
                            .unwrap_or(orig);
                        if alias == sym && !orig.is_empty() {
                            return Some((module, orig.to_owned()));
                        }
                    }
                }
            }
        }
    }
    None
}

fn find_symbol_def<'a>(root: Node<'a>, src: &str, sym: &str) -> Option<Node<'a>> {
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "function_declaration" | "class_declaration" => {
                if node
                    .child_by_field_name("name")
                    .is_some_and(|n| node_text(n, src).trim() == sym)
                {
                    return Some(node);
                }
            }
            "variable_declarator"
                if node
                    .child_by_field_name("name")
                    .is_some_and(|n| node_text(n, src).trim() == sym) =>
            {
                return Some(node);
            }
            _ => {}
        }
        let mut c = node.walk();
        for ch in node.named_children(&mut c) {
            stack.push(ch);
        }
    }
    None
}

fn collect_called_and_referenced_idents(node: Node<'_>, src: &str, out: &mut Vec<String>) {
    let mut seen = HashSet::new();
    let mut stack = vec![node];
    while let Some(n) = stack.pop() {
        if n.kind() == "identifier" {
            let name = node_text(n, src).trim();
            if !name.is_empty() && seen.insert(name) {
                out.push(name.to_owned());
            }
        }
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            stack.push(ch);
        }
    }
}

fn extract_typeof_import_spec(ty_node: Node<'_>, src: &str) -> Option<String> {
    let txt = node_text(ty_node, src);
    let (_, after) = txt.split_once("import(")?;
    let (raw, _) = after.split_once(')')?;
    let spec = unquote(raw);
    (spec.starts_with('.') || spec.starts_with("$lib/") || spec.starts_with("@/")).then_some(spec)
}

fn extract_primitive_typeof_guards(if_node: Node<'_>, src: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(cond) = if_node.child_by_field_name("condition") else {
        return out;
    };
    let mut stack = vec![cond];
    while let Some(n) = stack.pop() {
        if n.kind() == "binary_expression" {
            if let (Some(lhs), Some(op), Some(rhs)) = (
                n.child_by_field_name("left"),
                n.child_by_field_name("operator"),
                n.child_by_field_name("right"),
            ) {
                if node_text(op, src).trim() == "===" {
                    let lt = node_text(lhs, src).trim();
                    let rt = unquote(node_text(rhs, src));
                    if let Some(var) = lt.strip_prefix("typeof ").map(str::trim) {
                        if matches!(rt.as_str(), "number" | "boolean")
                            && var.chars().all(is_ident_char)
                        {
                            out.push(var.to_owned());
                        }
                    }
                }
            }
        }
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            stack.push(ch);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// AST node utility helpers
// ---------------------------------------------------------------------------

fn node_text<'a>(node: Node<'_>, src: &'a str) -> &'a str {
    node.utf8_text(src.as_bytes()).unwrap_or("")
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '$')
}

fn unquote(s: &str) -> String {
    let t = s.trim();
    t.strip_prefix('\'')
        .and_then(|r| r.strip_suffix('\''))
        .or_else(|| t.strip_prefix('"').and_then(|r| r.strip_suffix('"')))
        .or_else(|| t.strip_prefix('`').and_then(|r| r.strip_suffix('`')))
        .unwrap_or(t)
        .to_owned()
}

fn unwrap_transparent(mut n: Node<'_>) -> Node<'_> {
    while matches!(
        n.kind(),
        "parenthesized_expression"
            | "as_expression"
            | "satisfies_expression"
            | "non_null_expression"
            | "type_assertion"
            | "await_expression"
    ) {
        if let Some(ch) = n.named_child(0) {
            n = ch;
        } else {
            break;
        }
    }
    n
}

fn root_of<'a>(mut n: Node<'a>) -> Node<'a> {
    while let Some(p) = n.parent() {
        n = p;
    }
    n
}

fn find_node_at_span<'a>(root: Node<'a>, start: usize, end: usize) -> Option<Node<'a>> {
    let mut cur = root.descendant_for_byte_range(start, end)?;
    while cur.start_byte() == start && cur.end_byte() == end {
        if let Some(p) = cur.parent() {
            if p.start_byte() == start && p.end_byte() == end {
                cur = p;
                continue;
            }
        }
        break;
    }
    (cur.start_byte() == start && cur.end_byte() == end).then_some(cur)
}

fn first_expr_in_wrapper(root: Node<'_>) -> Option<Node<'_>> {
    let stmt = root.named_child(0)?;
    if stmt.kind() == "expression_statement" {
        stmt.named_child(0)
    } else {
        Some(stmt)
    }
}

fn fn_param_nodes(fn_node: Node<'_>) -> Vec<Node<'_>> {
    let mut out = Vec::new();
    if let Some(params) = fn_node.child_by_field_name("parameters") {
        let mut c = params.walk();
        for ch in params.named_children(&mut c) {
            if matches!(ch.kind(), "required_parameter" | "optional_parameter") {
                if let Some(pat) = ch.child_by_field_name("pattern") {
                    out.push(pat);
                }
            } else {
                out.push(ch);
            }
        }
    } else if let Some(p) = fn_node.child_by_field_name("parameter") {
        out.push(p);
    }
    out
}

fn collect_pattern_idents(pat: Node<'_>, src: &str, out: &mut Vec<String>) {
    match pat.kind() {
        "identifier" | "shorthand_property_identifier_pattern" => {
            let s = node_text(pat, src).trim();
            if !s.is_empty() {
                out.push(s.to_owned());
            }
        }
        "assignment_pattern" => {
            if let Some(left) = pat.child_by_field_name("left") {
                collect_pattern_idents(left, src, out);
            }
        }
        "pair_pattern" => {
            if let Some(val) = pat.child_by_field_name("value") {
                collect_pattern_idents(val, src, out);
            }
        }
        _ => {
            let mut c = pat.walk();
            for ch in pat.named_children(&mut c) {
                collect_pattern_idents(ch, src, out);
            }
        }
    }
}

fn extract_primary_type_ident(type_ann: Node<'_>, src: &str) -> Option<String> {
    let mut stack = vec![type_ann];
    while let Some(n) = stack.pop() {
        if matches!(n.kind(), "type_identifier" | "identifier") {
            let t = node_text(n, src).trim();
            if !t.is_empty() && t != "null" && t != "undefined" {
                return Some(t.to_owned());
            }
        }
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            stack.push(ch);
        }
    }
    None
}

fn extract_dynamic_import_spec(node: Node<'_>, src: &str) -> Option<String> {
    let n = unwrap_transparent(node);
    if n.kind() != "call_expression" {
        return None;
    }
    let f = n.child_by_field_name("function")?;
    if f.kind() != "import" && node_text(f, src).trim() != "import" {
        return None;
    }
    let arg0 = n.child_by_field_name("arguments")?.named_child(0)?;
    if arg0.kind() != "string" {
        return None;
    }
    let spec = unquote(node_text(arg0, src));
    (spec.starts_with('.') || spec.starts_with("$lib/") || spec.starts_with("@/")).then_some(spec)
}

fn extract_if_eq_guard<'a>(if_node: Node<'a>, src: &'a str) -> Option<(&'a str, &'a str)> {
    let cond = unwrap_transparent(if_node.child_by_field_name("condition")?);
    if cond.kind() != "binary_expression" {
        return None;
    }
    let op = node_text(cond.child_by_field_name("operator")?, src).trim();
    if op != "===" {
        return None;
    }
    let lhs = node_text(cond.child_by_field_name("left")?, src).trim();
    let rhs = node_text(cond.child_by_field_name("right")?, src).trim();
    let field = lhs.rsplit('.').next().unwrap_or(lhs).trim();
    let val = rhs
        .strip_prefix('\'')
        .and_then(|r| r.strip_suffix('\''))
        .or_else(|| rhs.strip_prefix('"').and_then(|r| r.strip_suffix('"')))?;
    (!field.is_empty() && !val.is_empty()).then_some((field, val))
}

fn write_excluded_by_tag_guard(w: WriteSite<'_>, tg: &TagGuard, src: &str) -> bool {
    if let Some((gf, gv)) = w.guard_field {
        if gf == tg.field && gv != tg.value {
            return true;
        }
    }
    // Check explicit literal discriminant in object literal `{ kind: 'link', ... }`
    let rhs = unwrap_transparent(w.rhs);
    if rhs.kind() == "object" {
        let mut c = rhs.walk();
        for ch in rhs.named_children(&mut c) {
            if ch.kind() == "pair" {
                if let (Some(k), Some(v)) = (
                    ch.child_by_field_name("key"),
                    ch.child_by_field_name("value"),
                ) {
                    if unquote(node_text(k, src)) == tg.field
                        && v.kind() == "string"
                        && unquote(node_text(v, src)) != tg.value
                    {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn is_empty_reset_node(node: Node<'_>, src: &str) -> bool {
    let n = unwrap_transparent(node);
    match n.kind() {
        "null" | "undefined" => true,
        "string" => unquote(node_text(n, src)).is_empty(),
        "array" => n.named_child_count() == 0,
        "object" => n.named_child_count() == 0,
        "new_expression" => {
            let ctor = n
                .child_by_field_name("constructor")
                .map(|c| node_text(c, src).trim())
                .unwrap_or("");
            matches!(ctor, "Map" | "WeakMap" | "Set")
                && n.child_by_field_name("arguments")
                    .is_none_or(|a| a.named_child_count() == 0)
        }
        "call_expression" => {
            let callee = n
                .child_by_field_name("function")
                .map(|f| node_text(f, src).trim())
                .unwrap_or("");
            if callee == "$state" || callee.starts_with("$state.") {
                return n
                    .child_by_field_name("arguments")
                    .and_then(|a| a.named_child(0))
                    .is_none_or(|arg| is_empty_reset_node(arg, src));
            }
            false
        }
        _ => false,
    }
}

fn object_has_computed_or_spread(obj: Node<'_>) -> bool {
    let mut c = obj.walk();
    for ch in obj.named_children(&mut c) {
        if ch.kind() == "spread_element" {
            return true;
        }
        if ch.kind() == "pair"
            && ch
                .child_by_field_name("key")
                .is_some_and(|k| k.kind() == "computed_property_name")
        {
            return true;
        }
    }
    false
}

fn object_has_prop(obj: Node<'_>, src: &str, prop: &str) -> bool {
    let mut c = obj.walk();
    for ch in obj.named_children(&mut c) {
        match ch.kind() {
            "pair" => {
                if ch
                    .child_by_field_name("key")
                    .is_some_and(|k| unquote(node_text(k, src)) == prop)
                {
                    return true;
                }
            }
            "shorthand_property_identifier" if node_text(ch, src).trim() == prop => {
                return true;
            }
            _ => {}
        }
    }
    false
}

fn is_loading_or_error_record_write(rhs: Node<'_>, src: &str, prop: &str) -> bool {
    let n = unwrap_transparent(rhs);
    // Unwrap `untrack(() => ({ ...previews, [id]: { key, loading: true } }))`
    let obj = if n.kind() == "call_expression"
        && n.child_by_field_name("function")
            .is_some_and(|f| node_text(f, src).trim() == "untrack")
    {
        let Some(cb) = n
            .child_by_field_name("arguments")
            .and_then(|a| a.named_child(0))
        else {
            return false;
        };
        let rets = collect_fn_return_exprs(cb);
        if rets.len() != 1 {
            return false;
        }
        unwrap_transparent(rets[0])
    } else {
        n
    };
    if obj.kind() != "object" {
        return false;
    }
    let mut saw_computed = false;
    let mut c = obj.walk();
    for ch in obj.named_children(&mut c) {
        if ch.kind() == "pair" {
            if let (Some(k), Some(v)) = (
                ch.child_by_field_name("key"),
                ch.child_by_field_name("value"),
            ) {
                if k.kind() == "computed_property_name" {
                    saw_computed = true;
                    let iv = unwrap_transparent(v);
                    if iv.kind() != "object" || object_has_prop(iv, src, prop) {
                        return false;
                    }
                }
            }
        }
    }
    saw_computed
}

fn is_self_reference(rhs: Node<'_>, src: &str, var: &str) -> bool {
    let n = unwrap_transparent(rhs);
    if n.kind() == "identifier" && node_text(n, src).trim() == var {
        return true;
    }
    false
}

/// Collects all top-level return expressions of a function/arrow node (without descending into
/// nested functions).
fn collect_fn_return_exprs<'a>(fn_node: Node<'a>) -> Vec<Node<'a>> {
    let Some(body) = fn_node.child_by_field_name("body") else {
        return Vec::new();
    };
    if body.kind() != "statement_block" {
        return vec![body];
    }
    let mut out = Vec::new();
    let mut stack = vec![body];
    while let Some(n) = stack.pop() {
        if n.kind() == "return_statement" {
            if let Some(expr) = n.named_child(0) {
                out.push(expr);
            }
            continue;
        }
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            if !matches!(
                ch.kind(),
                "arrow_function" | "function_expression" | "function_declaration"
            ) {
                stack.push(ch);
            }
        }
    }
    out
}

fn collect_object_prop_values<'a>(root: Node<'a>, src: &str, prop: &str) -> Vec<Node<'a>> {
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(n) = stack.pop() {
        if n.kind() == "pair" {
            if let (Some(k), Some(v)) =
                (n.child_by_field_name("key"), n.child_by_field_name("value"))
            {
                if unquote(node_text(k, src)) == prop {
                    out.push(v);
                }
            }
        }
        let mut c = n.walk();
        for ch in n.named_children(&mut c) {
            stack.push(ch);
        }
    }
    out
}

#[allow(clippy::disallowed_methods)] // `audit_notes::mark_sast` runs inside `spawn_blocking`
fn collect_local_ts_files(dir: &Path, root: &Path, max_depth: u8, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            if max_depth > 0 {
                collect_local_ts_files(&p, root, max_depth - 1, out);
            }
        } else if p
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| matches!(e, "ts" | "js"))
        {
            if let Ok(rel) = p.strip_prefix(root) {
                out.push(rel.to_string_lossy().replace('\\', "/"));
            }
        }
    }
}

pub(super) fn resolve_local_ts_path(root: &Path, from_path: &str, spec: &str) -> Option<String> {
    let base = if let Some(rest) = spec.strip_prefix("$lib/") {
        PathBuf::from("src/lib").join(rest)
    } else if let Some(rest) = spec.strip_prefix('$') {
        // SvelteKit / Vite `$shared/*`, `$features/*`, etc. path aliases -> `src/<alias>/*`.
        PathBuf::from("src").join(rest)
    } else if let Some(rest) = spec.strip_prefix("@/") {
        PathBuf::from("src").join(rest)
    } else {
        let dir = Path::new(from_path)
            .parent()
            .unwrap_or_else(|| Path::new(""));
        dir.join(spec)
    };
    let mut parts: Vec<std::ffi::OsString> = Vec::new();
    for comp in base.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                parts.pop()?;
            }
            std::path::Component::Normal(p) => parts.push(p.to_os_string()),
            _ => return None,
        }
    }
    let norm: PathBuf = parts.iter().collect();
    let norm_str = norm.to_string_lossy().replace('\\', "/");
    let stem = norm_str
        .strip_suffix(".js")
        .or_else(|| norm_str.strip_suffix(".mjs"))
        .unwrap_or(&norm_str);
    let candidates = [
        norm_str.clone(),
        format!("{stem}.ts"),
        format!("{stem}.svelte.ts"),
        format!("{stem}.js"),
        format!("{stem}/index.ts"),
        format!("{stem}/index.js"),
    ];
    candidates
        .into_iter()
        .find(|cand| root.join(cand).is_file())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::TempDir;

    fn write(dir: &Path, rel: &str, body: &str) {
        let p = dir.join(rel);
        if let Some(parent) = p.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        fs::write(p, body).unwrap();
    }

    #[test]
    fn ast_prover_handles_async_dynamic_import_and_derived_sanitizers() {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            "src/lib/html.ts",
            "const MAP: Record<string, string> = { '&': '&amp;', '<': '&lt;' };\n\
             export function escapeHtml(s: string) { return s.replace(/[&<>\"']/g, (c) => MAP[c]); }\n",
        );
        write(
            tmp.path(),
            "src/lib/sanitize.ts",
            "export function sanitizeHtml(raw: string) { const p = new DOMParser(); return p.parseFromString(raw, 'text/html').body.innerHTML; }\n",
        );
        write(
            tmp.path(),
            "src/lib/md.ts",
            "import { marked } from 'marked';\n\
             import { sanitizeHtml } from './sanitize';\n\
             function uncached(md: string) { return sanitizeHtml(marked.parse(md) as string); }\n\
             const cache = { get: (k: string) => uncached(k) };\n\
             export function renderGfm(md: string) { return cache.get(md); }\n\
             export function renderRawMd(md: string) { return marked.parse(md) as string; }\n",
        );
        write(
            tmp.path(),
            "src/Comp.svelte",
            "<script lang=\"ts\">\n\
             import { renderGfm, renderRawMd } from './lib/md';\n\
             let { rawProp }: { rawProp: string } = $props();\n\
             let reportHtml = $state('');\n\
             $effect(() => {\n\
               void import('./lib/md').then(({ renderGfm }) => { if (rawProp) reportHtml = renderGfm(rawProp); });\n\
             });\n\
             const safeDerived = $derived(\n\
               rawProp ? renderGfm(rawProp) : '',\n\
             );\n\
             const badDerived = $derived(renderRawMd(rawProp));\n\
             </script>\n\
             <div>{@html reportHtml}</div>\n\
             <div>{@html safeDerived}</div>\n\
             <div>{@html badDerived}</div>\n\
             <div>{@html rawProp}</div>\n",
        );

        let mut src = Sources::new(tmp.path());
        assert!(svelte_html_cleaned_note(&mut src, "src/Comp.svelte", 13).is_some());
        assert!(svelte_html_cleaned_note(&mut src, "src/Comp.svelte", 14).is_some());
        assert!(
            svelte_html_cleaned_note(&mut src, "src/Comp.svelte", 15).is_none(),
            "unsanitized marked.parse must stay flagged"
        );
        assert!(
            svelte_html_cleaned_note(&mut src, "src/Comp.svelte", 16).is_none(),
            "raw $props() must stay flagged"
        );
    }

    #[test]
    fn ast_prover_handles_discriminated_union_and_rejects_unguarded_html_arm() {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            "src/lib/sanitize.ts",
            "export function renderSafe(s: string) { return DOMPurify.sanitize(s); }\n",
        );
        write(
            tmp.path(),
            "src/Panel.svelte",
            "<script lang=\"ts\">\n\
             import { renderSafe } from './lib/sanitize';\n\
             let preview = $state<any>(null);\n\
             function load(kind: string, text: string) {\n\
               if (kind === 'html') {\n\
                 preview = { kind, html: text };\n\
               } else if (kind === 'md') {\n\
                 preview = { kind, html: renderSafe(text) };\n\
               }\n\
             }\n\
             </script>\n\
             {#if preview?.kind === 'md'}\n\
               <div>{@html preview.html}</div>\n\
             {:else if preview?.kind === 'html'}\n\
               <div>{@html preview.html}</div>\n\
             {/if}\n\
             <div>{@html preview.html}</div>\n",
        );

        let mut src = Sources::new(tmp.path());
        assert!(
            svelte_html_cleaned_note(&mut src, "src/Panel.svelte", 13).is_some(),
            "narrowed kind === 'md' arm is sanitized"
        );
        assert!(
            svelte_html_cleaned_note(&mut src, "src/Panel.svelte", 15).is_none(),
            "narrowed kind === 'html' arm is raw and MUST stay flagged"
        );
        assert!(
            svelte_html_cleaned_note(&mut src, "src/Panel.svelte", 17).is_none(),
            "unguarded union access could be raw 'html' arm and MUST stay flagged"
        );
    }

    #[test]
    fn ast_prover_handles_deep_derived_ring_buffer_and_rejects_unescaped_variant() {
        let tmp = TempDir::new().unwrap();
        write(
            tmp.path(),
            "src/lib/html.ts",
            "export function escapeHtml(s: string) { return s.replace(/[&<>\"']/g, () => ''); }\n",
        );
        write(
            tmp.path(),
            "src/Logs.svelte",
            "<script lang=\"ts\">\n\
             import { escapeHtml } from './lib/html';\n\
             interface LogLine { id: number; raw: string; html: string; }\n\
             let lines = $state.raw<LogLine[]>([]);\n\
             let filter = $state('');\n\
             const esc = escapeHtml;\n\
             function makeLogLine(raw: string): LogLine {\n\
               const html = esc(raw).replace(/(ERR)/g, '<span>$1</span>');\n\
               return { id: 1, raw, html };\n\
             }\n\
             function enforceByteBudget(entries: LogLine[]): { kept: LogLine[]; cut: boolean } {\n\
               return entries.length > 10 ? { kept: entries.slice(1), cut: true } : { kept: entries, cut: false };\n\
             }\n\
             function splitIntoLogLines(s: string): { entries: LogLine[] } {\n\
               if (!s) return { entries: [] };\n\
               return { entries: s.split('\\n').map((p) => makeLogLine(p)) };\n\
             }\n\
             function setContent(next: string) {\n\
               const parsed = splitIntoLogLines(next);\n\
               const budgeted = enforceByteBudget(parsed.entries);\n\
               lines = budgeted.kept;\n\
             }\n\
             function appendContent(chunk: string) {\n\
               const nextLines = lines.slice();\n\
               nextLines[0] = makeLogLine(chunk);\n\
               nextLines.push(makeLogLine(chunk));\n\
               const budgeted = enforceByteBudget(nextLines);\n\
               lines = budgeted.kept;\n\
             }\n\
             const visibleLines = $derived.by(() => {\n\
               if (!filter) return lines;\n\
               const out: LogLine[] = [];\n\
               for (let i = 0; i < lines.length; i++) out.push(lines[i]);\n\
               return out;\n\
             });\n\
             const renderedLines = $derived.by(() => visibleLines.slice(0, 300));\n\
             </script>\n\
             {#each renderedLines as line (line.id)}\n\
               <div>{@html line.html || '\\u200b'}</div>\n\
             {/each}\n",
        );
        write(
            tmp.path(),
            "src/BadLogs.svelte",
            "<script lang=\"ts\">\n\
             interface LogLine { id: number; raw: string; html: string; }\n\
             let lines = $state.raw<LogLine[]>([]);\n\
             function makeLogLine(raw: string): LogLine {\n\
               const html = raw.replace(/(ERR)/g, '<span>$1</span>');\n\
               return { id: 1, raw, html };\n\
             }\n\
             function setContent(next: string) {\n\
               lines = next.split('\\n').map((p) => makeLogLine(p));\n\
             }\n\
             const renderedLines = $derived.by(() => lines.slice(0, 300));\n\
             </script>\n\
             {#each renderedLines as line (line.id)}\n\
               <div>{@html line.html || '\\u200b'}</div>\n\
             {/each}\n",
        );

        let mut src = Sources::new(tmp.path());
        assert!(
            svelte_html_cleaned_note(&mut src, "src/Logs.svelte", 39).is_some(),
            "deep escaped ring buffer must be recognized as sanitized"
        );
        assert!(
            svelte_html_cleaned_note(&mut src, "src/BadLogs.svelte", 14).is_none(),
            "unescaped log line must stay flagged"
        );
    }
}
