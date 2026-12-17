//! Generic, deterministic Java AST abstract interpreter built on `tree-sitter-java`.
//!
//! Performs bounded, fail-safe static verification (zero AI, zero benchmark-specific
//! heuristics):
//! - Constant folding for integer/char/boolean arithmetic and pure `String` / `StringBuilder`
//!   operations (`charAt`, `length`, `substring`, `equals`, `concat`, `toLowerCase`, etc.).
//! - Dead-branch pruning for constant `if`, ternary (`?:`), and `switch` statements (with Java
//!   case fall-through semantics).
//! - Flow-sensitive bounded container-slot tracking for `java.util.List` (`add`, `set`,
//!   `remove`, `clear`, `get`), `java.util.Map` (`put`, `remove`, `clear`, `get`), and arrays.
//! - CWE-typed sanitizer modeling (`escapeHtml`/`encodeForHTML` sanitizes XSS only, never
//!   SQLi/CMDi/TrustBoundary; `encodeForSQL` sanitizes SQLi only, etc.).
//! - Bounded 1-hop helper, inner-class, factory-method, and CHA interface implementation
//!   resolution across project-local classes.
//! - Standard J2EE / JDK external taint sources, sinks, and `.properties` config lookup.
//!
//! **Fail-safe invariant:** Any unmodeled construct (loops, reflection, dynamic indices,
//! unknown external methods, or budget exhaustion) collapses to [`AbstractValue::Unknown`],
//! which **never** refutes a Stage-1 finding.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use tree_sitter::{Node, Parser, Tree};

const MAX_LIST_SLOTS: usize = 64;
const MAX_CALL_DEPTH: u8 = 2;
const MAX_UNKNOWN_BRANCH_DEPTH: u8 = 4;
const MAX_EVAL_DEPTH: u16 = 160;
const MAX_GUARD_DEPTH: u8 = 64;
/// Deterministic per-method AST evaluation step budget (eliminates wall-clock jitter
/// while guaranteeing linear-time bounded analysis on pathological methods).
const MAX_TOP_LEVEL_STEPS: u32 = 1_500;
const MAX_HELPER_STEPS: u32 = 300;

/// Bitmask of CWE categories a value has been sanitized against.
pub(crate) const CWE_MASK_XSS: u16 = 1 << 0;
pub(crate) const CWE_MASK_SQLI: u16 = 1 << 1;
pub(crate) const CWE_MASK_CMDI: u16 = 1 << 2;
pub(crate) const CWE_MASK_LDAPI: u16 = 1 << 3;
pub(crate) const CWE_MASK_XPATHI: u16 = 1 << 4;
pub(crate) const CWE_MASK_PATH: u16 = 1 << 5;
pub(crate) const CWE_MASK_TRUST: u16 = 1 << 6;
pub(crate) const CWE_MASK_CRLF: u16 = 1 << 7;
pub(crate) const CWE_MASK_REDIRECT: u16 = 1 << 8;
pub(crate) const CWE_MASK_CODE: u16 = 1 << 9;
pub(crate) const CWE_MASK_DESER: u16 = 1 << 10;
pub(crate) const CWE_MASK_XXE: u16 = 1 << 11;
pub(crate) const CWE_MASK_ALL_INJECTION: u16 = CWE_MASK_XSS
    | CWE_MASK_SQLI
    | CWE_MASK_CMDI
    | CWE_MASK_LDAPI
    | CWE_MASK_XPATHI
    | CWE_MASK_PATH
    | CWE_MASK_TRUST
    | CWE_MASK_CRLF
    | CWE_MASK_REDIRECT
    | CWE_MASK_CODE
    | CWE_MASK_DESER
    | CWE_MASK_XXE;

pub(crate) fn cwe_to_mask(cwe: &str) -> u16 {
    match cwe {
        "CWE-79" | "CWE-80" | "CWE-81" | "CWE-83" => CWE_MASK_XSS,
        "CWE-89" => CWE_MASK_SQLI,
        "CWE-78" => CWE_MASK_CMDI,
        "CWE-90" => CWE_MASK_LDAPI,
        "CWE-643" => CWE_MASK_XPATHI,
        "CWE-22" | "CWE-23" | "CWE-36" => CWE_MASK_PATH,
        "CWE-501" => CWE_MASK_TRUST,
        "CWE-113" => CWE_MASK_CRLF,
        "CWE-601" => CWE_MASK_REDIRECT,
        "CWE-94" | "CWE-95" => CWE_MASK_CODE,
        "CWE-502" => CWE_MASK_DESER,
        "CWE-611" => CWE_MASK_XXE,
        _ => 0,
    }
}

/// Abstract value lattice used during intra-method and 1-hop inter-procedural verification.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum AbstractValue {
    ConstInt(i64),
    ConstChar(char),
    ConstBool(bool),
    ConstStr(String),
    /// Provably constant/literal-derived or safe primitive (safe for ALL CWEs).
    Clean,
    /// Tainted input that passed through a CWE-specific sanitizer (safe ONLY for CWEs in mask,
    /// still Tainted for every other CWE!).
    Sanitized(u16),
    /// Unknown (non-tainted) input that passed through a CWE-specific sanitizer (provably safe
    /// ONLY for CWEs in mask, remains Unknown — never Tainted — for every other CWE!).
    SafeFor(u16),
    /// Derived from an untrusted external source (HTTP request, env, stream, etc.).
    Tainted,
    /// Conservative top value for unmodeled control/data flow — NEVER refutes a finding.
    Unknown,
}

impl AbstractValue {
    pub(crate) fn is_provably_safe_for(&self, cwe_mask: u16) -> bool {
        match self {
            Self::ConstInt(_)
            | Self::ConstChar(_)
            | Self::ConstBool(_)
            | Self::ConstStr(_)
            | Self::Clean => true,
            Self::Sanitized(m) | Self::SafeFor(m) => cwe_mask != 0 && (*m & cwe_mask) == cwe_mask,
            Self::Tainted | Self::Unknown => false,
        }
    }

    pub(crate) fn is_tainted_for(&self, cwe_mask: u16) -> bool {
        match self {
            Self::Tainted => true,
            Self::Sanitized(m) => cwe_mask == 0 || (*m & cwe_mask) != cwe_mask,
            _ => false,
        }
    }

    pub(crate) fn is_any_tainted(&self) -> bool {
        matches!(self, Self::Tainted | Self::Sanitized(_))
    }

    pub(crate) fn is_always_safe(&self) -> bool {
        matches!(
            self,
            Self::ConstInt(_)
                | Self::ConstChar(_)
                | Self::ConstBool(_)
                | Self::ConstStr(_)
                | Self::Clean
        )
    }

    /// Applies a CWE-typed sanitizer mask without fabricating taint on `Unknown` or `Clean` inputs.
    pub(crate) fn with_sanitized(&self, mask: u16) -> Self {
        match self {
            Self::ConstInt(_)
            | Self::ConstChar(_)
            | Self::ConstBool(_)
            | Self::ConstStr(_)
            | Self::Clean => Self::Clean,
            Self::Tainted => Self::Sanitized(mask),
            Self::Sanitized(m) => Self::Sanitized(m | mask),
            Self::SafeFor(m) => Self::SafeFor(m | mask),
            Self::Unknown => Self::SafeFor(mask),
        }
    }

    pub(crate) fn join(&self, other: &Self) -> Self {
        if self == other {
            return self.clone();
        }
        match (self, other) {
            (Self::Tainted, _) | (_, Self::Tainted) => Self::Tainted,
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            (Self::Sanitized(a), Self::Sanitized(b))
            | (Self::Sanitized(a), Self::SafeFor(b))
            | (Self::SafeFor(b), Self::Sanitized(a)) => {
                let both = a & b;
                if both == 0 {
                    Self::Tainted
                } else {
                    Self::Sanitized(both)
                }
            }
            (Self::SafeFor(a), Self::SafeFor(b)) => {
                let both = a & b;
                if both == 0 {
                    Self::Unknown
                } else {
                    Self::SafeFor(both)
                }
            }
            (Self::Sanitized(m), _) | (_, Self::Sanitized(m)) => Self::Sanitized(*m),
            (Self::SafeFor(m), _) | (_, Self::SafeFor(m)) => Self::SafeFor(*m),
            _ => Self::Clean,
        }
    }

    pub(crate) fn as_const_int(&self) -> Option<i64> {
        match self {
            Self::ConstInt(n) => Some(*n),
            Self::ConstChar(c) => Some(*c as i64),
            _ => None,
        }
    }

    pub(crate) fn as_const_str(&self) -> Option<String> {
        match self {
            Self::ConstStr(s) => Some(s.clone()),
            Self::ConstInt(n) => Some(n.to_string()),
            Self::ConstChar(c) => Some(c.to_string()),
            Self::ConstBool(b) => Some(b.to_string()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ListState {
    Known(Vec<AbstractValue>),
    Opaque(AbstractValue),
}

impl ListState {
    pub(crate) fn join(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Known(a), Self::Known(b)) if a.len() == b.len() => {
                Self::Known(a.iter().zip(b.iter()).map(|(x, y)| x.join(y)).collect())
            }
            (a, b) => Self::Opaque(a.summary().join(&b.summary())),
        }
    }

    pub(crate) fn summary(&self) -> AbstractValue {
        match self {
            Self::Known(items) => {
                if items.is_empty() {
                    AbstractValue::Clean
                } else {
                    items
                        .iter()
                        .fold(AbstractValue::Clean, |acc, v| acc.join(v))
                }
            }
            Self::Opaque(v) => v.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum MapState {
    Known(HashMap<String, AbstractValue>),
    Opaque(AbstractValue),
}

impl MapState {
    pub(crate) fn join(&self, other: &Self) -> Self {
        match (self, other) {
            (Self::Known(a), Self::Known(b)) => {
                let mut merged = HashMap::new();
                for key in a.keys().chain(b.keys()) {
                    let va = a.get(key).unwrap_or(&AbstractValue::Clean);
                    let vb = b.get(key).unwrap_or(&AbstractValue::Clean);
                    merged.insert(key.clone(), va.join(vb));
                }
                Self::Known(merged)
            }
            (a, b) => Self::Opaque(a.summary().join(&b.summary())),
        }
    }

    pub(crate) fn summary(&self) -> AbstractValue {
        match self {
            Self::Known(entries) => entries
                .values()
                .fold(AbstractValue::Clean, |acc, v| acc.join(v)),
            Self::Opaque(v) => v.clone(),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub(crate) struct Env {
    pub(crate) vars: HashMap<String, AbstractValue>,
    pub(crate) lists: HashMap<String, ListState>,
    pub(crate) maps: HashMap<String, MapState>,
    pub(crate) var_types: HashMap<String, String>,
    pub(crate) var_pkgs: HashMap<String, String>,
    pub(crate) obj_concrete: HashMap<String, String>,
    pub(crate) obj_has_request: HashSet<String>,
    pub(crate) builders: HashMap<String, AbstractValue>,
    /// Variables whose value was explicitly canonicalized/normalized (e.g. `getCanonicalPath()`,
    /// `normalize()`, `realpath()`, `filepath.Clean()`), required before a `startsWith` prefix
    /// check can prove path-traversal safety.
    pub(crate) normalized_vars: HashSet<String>,
}

impl Env {
    pub(crate) fn join(&self, other: &Self) -> Self {
        let mut out = Self::default();
        for key in self.vars.keys().chain(other.vars.keys()) {
            let a = self.vars.get(key).unwrap_or(&AbstractValue::Unknown);
            let b = other.vars.get(key).unwrap_or(&AbstractValue::Unknown);
            out.vars.insert(key.clone(), a.join(b));
        }
        for key in self.lists.keys().chain(other.lists.keys()) {
            match (self.lists.get(key), other.lists.get(key)) {
                (Some(a), Some(b)) => {
                    out.lists.insert(key.clone(), a.join(b));
                }
                (Some(_), None) | (None, Some(_)) => {
                    out.lists
                        .insert(key.clone(), ListState::Opaque(AbstractValue::Unknown));
                }
                (None, None) => {}
            }
        }
        for key in self.maps.keys().chain(other.maps.keys()) {
            match (self.maps.get(key), other.maps.get(key)) {
                (Some(a), Some(b)) => {
                    out.maps.insert(key.clone(), a.join(b));
                }
                (Some(_), None) | (None, Some(_)) => {
                    out.maps
                        .insert(key.clone(), MapState::Opaque(AbstractValue::Unknown));
                }
                (None, None) => {}
            }
        }
        for key in self.builders.keys().chain(other.builders.keys()) {
            let a = self.builders.get(key).unwrap_or(&AbstractValue::Unknown);
            let b = other.builders.get(key).unwrap_or(&AbstractValue::Unknown);
            out.builders.insert(key.clone(), a.join(b));
        }
        out.var_types = self.var_types.clone();
        for (k, v) in &other.var_types {
            out.var_types.entry(k.clone()).or_insert_with(|| v.clone());
        }
        out.var_pkgs = self.var_pkgs.clone();
        for (k, v) in &other.var_pkgs {
            if out.var_pkgs.get(k) != Some(v) {
                out.var_pkgs.remove(k);
            }
        }
        for (k, v) in &self.obj_concrete {
            if other.obj_concrete.get(k) == Some(v) {
                out.obj_concrete.insert(k.clone(), v.clone());
            }
        }
        out.obj_has_request = self
            .obj_has_request
            .union(&other.obj_has_request)
            .cloned()
            .collect();
        out.normalized_vars = self
            .normalized_vars
            .intersection(&other.normalized_vars)
            .cloned()
            .collect();
        out
    }

    pub(crate) fn get_var(&self, name: &str) -> AbstractValue {
        if let Some(v) = self.vars.get(name) {
            return v.clone();
        }
        if let Some(l) = self.lists.get(name) {
            return l.summary();
        }
        if let Some(m) = self.maps.get(name) {
            return m.summary();
        }
        if let Some(b) = self.builders.get(name) {
            return b.clone();
        }
        AbstractValue::Unknown
    }
}

/// Cached parsed Java file for bounded 1-hop cross-file resolution.
pub(crate) struct ParsedJavaFile {
    pub(crate) source: String,
    pub(crate) tree: Tree,
}

type SummaryKey = (String, String, Vec<AbstractValue>, bool);
type MethodSummaryResult = Option<(AbstractValue, Option<String>)>;

const MAX_PARSED_CLASS_CACHE: usize = 256;
const MAX_PREPASS_NODES: usize = 4_096;

/// Lightweight project-wide index of Java classes, interface implementations (CHA),
/// `.properties` configuration values, and memoized 1-hop method summaries.
pub(crate) struct ProjectIndex {
    pub(crate) classes: HashMap<String, PathBuf>,
    pub(crate) properties: HashMap<String, String>,
    cache: Mutex<HashMap<PathBuf, Arc<ParsedJavaFile>>>,
    summary_cache: Mutex<HashMap<SummaryKey, MethodSummaryResult>>,
}

impl ProjectIndex {
    pub(crate) fn new(
        classes: HashMap<String, PathBuf>,
        properties: HashMap<String, String>,
    ) -> Self {
        Self {
            classes,
            properties,
            cache: Mutex::new(HashMap::new()),
            summary_cache: Mutex::new(HashMap::new()),
        }
    }

    pub(crate) fn cached_summary(
        &self,
        key: &SummaryKey,
    ) -> Option<Option<(AbstractValue, Option<String>)>> {
        self.summary_cache.lock().ok()?.get(key).cloned()
    }

    pub(crate) fn store_summary(
        &self,
        key: SummaryKey,
        val: Option<(AbstractValue, Option<String>)>,
    ) {
        if let Ok(mut guard) = self.summary_cache.lock() {
            if guard.len() < 4096 {
                guard.insert(key, val);
            }
        }
    }

    pub(crate) fn load_class(&self, class_name: &str) -> Option<Arc<ParsedJavaFile>> {
        let path = self.classes.get(class_name)?.clone();
        if let Ok(guard) = self.cache.lock() {
            if let Some(cached) = guard.get(&path) {
                return Some(Arc::clone(cached));
            }
        }
        let meta = std::fs::metadata(&path).ok()?;
        if meta.len() > super::MAX_SOURCE_BYTES {
            return None;
        }
        let source = std::fs::read_to_string(&path).ok()?;
        let tree = parse_java(&source)?;
        let parsed = Arc::new(ParsedJavaFile { source, tree });
        if let Ok(mut guard) = self.cache.lock() {
            if guard.len() < MAX_PARSED_CLASS_CACHE {
                guard.insert(path, Arc::clone(&parsed));
            }
        }
        Some(parsed)
    }
}

std::thread_local! {
    static JAVA_PARSER: std::cell::RefCell<Parser> = {
        let mut p = Parser::new();
        let _ = p.set_language(&tree_sitter_java::LANGUAGE.into());
        std::cell::RefCell::new(p)
    };
}

pub(crate) fn parse_java(source: &str) -> Option<Tree> {
    JAVA_PARSER.with(|cell| cell.borrow_mut().parse(source, None))
}

/// A deterministic sink observation recorded while interpreting a reachable statement.
#[derive(Debug, Clone)]
pub(crate) struct SinkObservation {
    pub(crate) line: u64,
    pub(crate) cwe: &'static str,
    pub(crate) rule_id: &'static str,
    pub(crate) message: &'static str,
}

/// Result of analyzing one Java method body.
#[derive(Debug, Default)]
pub(crate) struct MethodAnalysis {
    /// 1-based line numbers executed on at least one live (non-dead) path.
    pub(crate) reachable_lines: HashSet<u64>,
    /// Inclusive 1-based `(start_line, end_line)` ranges of branches provably pruned
    /// because their guard (`if`/`switch`) folded to a compile-time constant.
    pub(crate) pruned_ranges: Vec<(u64, u64)>,
    /// (Line, CWE mask) -> evaluated sink-relevant argument(s) for recognized standard sinks.
    pub(crate) line_sink_args: HashMap<(u64, u16), Vec<AbstractValue>>,
    /// Standard sink observations with provably `Tainted` or weak-crypto arguments.
    pub(crate) detected_sinks: Vec<SinkObservation>,
    /// True if analysis hit its step/depth budget or encountered a syntax error.
    pub(crate) incomplete: bool,
}

type SameFileCache = HashMap<
    (
        Option<String>,
        String,
        Vec<AbstractValue>,
        Vec<Option<String>>,
    ),
    Option<(AbstractValue, Option<String>)>,
>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FlowAction {
    Continue,
    Break,
    Return,
}

pub(crate) struct MethodEvaluator<'a> {
    source: &'a str,
    file_tree: &'a Tree,
    project: &'a ProjectIndex,
    depth: u8,
    branch_depth: u8,
    eval_depth: u16,
    in_loop_depth: u8,
    steps: u32,
    shared_steps: Option<&'a std::cell::Cell<u32>>,
    same_file_cache: SameFileCache,
    analysis: MethodAnalysis,
    return_val: Option<AbstractValue>,
    /// Three-state join for returned concrete class: `None` = no return seen yet,
    /// `Some(Some(cls))` = all returns agreed on exact `cls`, `Some(None)` = disagreed/unknown.
    return_concrete_class: Option<Option<String>>,
}

impl<'a> MethodEvaluator<'a> {
    pub(crate) fn new(
        source: &'a str,
        file_tree: &'a Tree,
        project: &'a ProjectIndex,
        depth: u8,
    ) -> Self {
        Self {
            source,
            file_tree,
            project,
            depth,
            branch_depth: 0,
            eval_depth: 0,
            in_loop_depth: 0,
            steps: 0,
            shared_steps: None,
            same_file_cache: HashMap::new(),
            analysis: MethodAnalysis::default(),
            return_val: None,
            return_concrete_class: None,
        }
    }

    fn with_shared_budget(
        source: &'a str,
        file_tree: &'a Tree,
        project: &'a ProjectIndex,
        depth: u8,
        eval_depth: u16,
        shared_steps: &'a std::cell::Cell<u32>,
    ) -> Self {
        let mut s = Self::new(source, file_tree, project, depth);
        s.eval_depth = eval_depth;
        s.shared_steps = Some(shared_steps);
        s
    }

    pub(crate) fn analyze_method(
        mut self,
        method_node: Node<'a>,
        initial_env: Env,
    ) -> (MethodAnalysis, Option<AbstractValue>, Option<String>) {
        let mut env = initial_env;
        if let Some(params) = method_node.child_by_field_name("parameters") {
            let mut cursor = params.walk();
            for child in params.children(&mut cursor) {
                if child.kind() == "formal_parameter" || child.kind() == "spread_parameter" {
                    let ty = child
                        .child_by_field_name("type")
                        .map(|n| self.text(n).to_owned())
                        .unwrap_or_default();
                    let name = child
                        .child_by_field_name("name")
                        .map(|n| self.text(n).to_owned())
                        .unwrap_or_default();
                    if !name.is_empty() {
                        let simple = simple_type_name(&ty);
                        env.var_types.insert(name.clone(), simple.clone());
                        if let Some(pkg) = super::frameworks::java::extract_type_package(&ty) {
                            env.var_pkgs.insert(name.clone(), pkg);
                        }
                        let param_txt = self.text(child);
                        let is_annotated_src =
                            super::frameworks::java::is_annotated_source_param(param_txt);
                        let init_val = if simple == "Cookie" || is_annotated_src {
                            AbstractValue::Tainted
                        } else {
                            AbstractValue::Unknown
                        };
                        if ty.contains('[') || child.kind() == "spread_parameter" {
                            env.lists
                                .entry(name.clone())
                                .or_insert_with(|| ListState::Opaque(init_val.clone()));
                        }
                        env.vars.entry(name).or_insert(init_val);
                    }
                }
            }
        }
        if let Some(body) = method_node.child_by_field_name("body") {
            let _ = self.exec_stmt(body, &mut env);
        }
        (
            self.analysis,
            self.return_val,
            self.return_concrete_class.flatten(),
        )
    }

    fn text(&self, node: Node<'a>) -> &'a str {
        node.utf8_text(self.source.as_bytes()).unwrap_or("")
    }

    fn line_of(&self, node: Node<'a>) -> u64 {
        node.start_position().row as u64 + 1
    }

    fn expired(&mut self) -> bool {
        self.steps = self.steps.saturating_add(1);
        if let Some(shared) = self.shared_steps {
            let total = shared.get().saturating_add(1);
            shared.set(total);
            if total > MAX_TOP_LEVEL_STEPS {
                self.analysis.incomplete = true;
                return true;
            }
        }
        let budget = if self.depth == 0 {
            MAX_TOP_LEVEL_STEPS
        } else {
            MAX_HELPER_STEPS
        };
        if self.steps > budget || self.eval_depth > MAX_EVAL_DEPTH {
            self.analysis.incomplete = true;
            true
        } else {
            false
        }
    }

    fn mark_line(&mut self, node: Node<'a>) {
        let start = node.start_position().row as u64 + 1;
        let end = node.end_position().row as u64 + 1;
        if end.saturating_sub(start) <= 6 {
            for line in start..=end {
                self.analysis.reachable_lines.insert(line);
            }
        } else {
            self.analysis.reachable_lines.insert(start);
        }
    }

    fn mark_pruned(&mut self, node: Node<'a>) {
        // Never mark code inside a loop body as dead: loop-carried mutations can make
        // branches reachable on subsequent iterations.
        if self.in_loop_depth > 0 {
            return;
        }
        let start = node.start_position().row as u64 + 1;
        let end = node.end_position().row as u64 + 1;
        self.analysis.pruned_ranges.push((start, end));
    }

    fn exec_stmt(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        if self.eval_depth >= MAX_EVAL_DEPTH || self.expired() {
            self.analysis.incomplete = true;
            return FlowAction::Continue;
        }
        self.eval_depth += 1;
        let res = self.exec_stmt_inner(node, env);
        self.eval_depth -= 1;
        res
    }

    fn exec_stmt_inner(&mut self, node: Node<'a>, env: &mut Env) -> FlowAction {
        match node.kind() {
            "block" | "constructor_body" => {
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    let act = self.exec_stmt(child, env);
                    if act != FlowAction::Continue {
                        return act;
                    }
                }
                FlowAction::Continue
            }
            "local_variable_declaration" => {
                self.mark_line(node);
                let raw_ty = node
                    .child_by_field_name("type")
                    .map(|n| self.text(n).to_owned())
                    .unwrap_or_default();
                let ty = simple_type_name(&raw_ty);
                let is_array = raw_ty.contains('[');
                let pkg = super::frameworks::java::extract_type_package(&raw_ty);
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if child.kind() == "variable_declarator" {
                        let Some(name_node) = child.child_by_field_name("name") else {
                            continue;
                        };
                        let name = self.text(name_node).to_owned();
                        if !ty.is_empty() {
                            env.var_types.insert(name.clone(), ty.clone());
                        }
                        if let Some(ref p) = pkg {
                            env.var_pkgs.insert(name.clone(), p.clone());
                        } else {
                            env.var_pkgs.remove(&name);
                        }
                        if let Some(val_node) = child.child_by_field_name("value") {
                            self.assign_var(&name, &raw_ty, val_node, env);
                        } else {
                            env.obj_concrete.remove(&name);
                            env.normalized_vars.remove(&name);
                            if is_array {
                                env.lists.insert(
                                    name.clone(),
                                    ListState::Opaque(AbstractValue::Unknown),
                                );
                            }
                            env.vars.insert(name, AbstractValue::Unknown);
                        }
                    }
                }
                FlowAction::Continue
            }
            "expression_statement" => {
                self.mark_line(node);
                if let Some(expr) = node.named_child(0) {
                    let _ = self.eval_expr(expr, env);
                }
                FlowAction::Continue
            }
            "return_statement" => {
                self.mark_line(node);
                if let Some(expr) = node.named_child(0) {
                    let concrete = self.extract_concrete_class(expr, env);
                    self.return_concrete_class = match (&self.return_concrete_class, concrete) {
                        (None, c) => Some(c),
                        (Some(Some(prev)), Some(cur)) if prev == &cur => Some(Some(cur)),
                        _ => Some(None),
                    };
                    let val = self.eval_expr(expr, env);
                    self.return_val = Some(match &self.return_val {
                        Some(prev) => prev.join(&val),
                        None => val,
                    });
                }
                FlowAction::Return
            }
            "break_statement" | "continue_statement" => {
                self.mark_line(node);
                if node.named_child_count() > 0 {
                    self.analysis.incomplete = true;
                }
                FlowAction::Break
            }
            "throw_statement" => {
                self.mark_line(node);
                FlowAction::Return
            }
            "if_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                let cond_val = node
                    .child_by_field_name("condition")
                    .map(|c| self.eval_expr(c, env))
                    .unwrap_or(AbstractValue::Unknown);
                let cons = node.child_by_field_name("consequence");
                let alt = node.child_by_field_name("alternative");
                match cond_val {
                    AbstractValue::ConstBool(true) => {
                        if let Some(a) = alt {
                            self.mark_pruned(a);
                        }
                        if let Some(c) = cons {
                            return self.exec_stmt(c, env);
                        }
                        FlowAction::Continue
                    }
                    AbstractValue::ConstBool(false) => {
                        if let Some(c) = cons {
                            self.mark_pruned(c);
                        }
                        if let Some(a) = alt {
                            return self.exec_stmt(a, env);
                        }
                        FlowAction::Continue
                    }
                    _ => {
                        if self.branch_depth >= MAX_UNKNOWN_BRANCH_DEPTH {
                            // Beyond nested-branch cap: mark method incomplete so no findings
                            // are refuted under degraded branch precision, while still evaluating
                            // both arms for recall augmentation.
                            self.analysis.incomplete = true;
                            let pre = env.clone();
                            if let Some(c) = cons {
                                let _ = self.exec_stmt(c, env);
                            }
                            let after_then = env.clone();
                            *env = pre;
                            if let Some(a) = alt {
                                let _ = self.exec_stmt(a, env);
                            }
                            *env = env.join(&after_then);
                            return FlowAction::Continue;
                        }
                        self.branch_depth += 1;
                        let mut env_then = env.clone();
                        let mut env_else = env.clone();
                        if let Some(cond_node) = node.child_by_field_name("condition") {
                            self.apply_guard_refinements(cond_node, true, &mut env_then, 0);
                            self.apply_guard_refinements(cond_node, false, &mut env_else, 0);
                        }
                        let act_then = cons
                            .map(|c| self.exec_stmt(c, &mut env_then))
                            .unwrap_or(FlowAction::Continue);
                        let act_else = alt
                            .map(|a| self.exec_stmt(a, &mut env_else))
                            .unwrap_or(FlowAction::Continue);
                        self.branch_depth -= 1;
                        match (act_then, act_else) {
                            (FlowAction::Return, FlowAction::Return) => {
                                *env = env_then.join(&env_else);
                                FlowAction::Return
                            }
                            (FlowAction::Return, _) => {
                                *env = env_else;
                                act_else
                            }
                            (_, FlowAction::Return) => {
                                *env = env_then;
                                act_then
                            }
                            (FlowAction::Break, FlowAction::Break) => {
                                *env = env_then.join(&env_else);
                                FlowAction::Break
                            }
                            (FlowAction::Break, _) | (_, FlowAction::Break) => {
                                if self.in_loop_depth == 0 {
                                    self.analysis.incomplete = true;
                                }
                                *env = env_then.join(&env_else);
                                FlowAction::Continue
                            }
                            _ => {
                                *env = env_then.join(&env_else);
                                FlowAction::Continue
                            }
                        }
                    }
                }
            }
            "switch_expression" => {
                self.exec_switch(node, env);
                FlowAction::Continue
            }
            "try_statement" | "try_with_resources_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                if let Some(resources) = node.child_by_field_name("resources") {
                    let mut rc = resources.walk();
                    for r in resources.named_children(&mut rc) {
                        if r.kind() == "resource" {
                            let ty = r
                                .child_by_field_name("type")
                                .map(|n| simple_type_name(self.text(n)))
                                .unwrap_or_default();
                            if let (Some(name_n), Some(val_n)) = (
                                r.child_by_field_name("name"),
                                r.child_by_field_name("value"),
                            ) {
                                let name = self.text(name_n).to_owned();
                                if !ty.is_empty() {
                                    env.var_types.insert(name.clone(), ty.clone());
                                }
                                self.assign_var(&name, &ty, val_n, env);
                            } else if let Some(expr) = r.named_child(0) {
                                let _ = self.eval_expr(expr, env);
                            }
                        }
                    }
                }
                let before_try = env.clone();
                if let Some(body) = node.child_by_field_name("body") {
                    let _ = self.exec_stmt(body, env);
                }
                // A mid-body exception can occur after any partial assignment inside `try`,
                // so havoc every variable written in `try` before entering `catch`.
                let mut catch_base = before_try.join(env);
                if let Some(body) = node.child_by_field_name("body") {
                    self.havoc_assigned_vars(body, &mut catch_base);
                }
                let mut cursor = node.walk();
                for child in node.named_children(&mut cursor) {
                    if child.kind() == "catch_clause" {
                        if let Some(cb) = child.child_by_field_name("body") {
                            let mut catch_env = catch_base.clone();
                            let mut cc = child.walk();
                            for ch in child.named_children(&mut cc) {
                                if ch.kind() == "catch_formal_parameter" {
                                    if let Some(pn) = ch.child_by_field_name("name") {
                                        clear_var_to_unknown(self.text(pn), &mut catch_env);
                                    }
                                }
                            }
                            let _ = self.exec_stmt(cb, &mut catch_env);
                            *env = env.join(&catch_env);
                        }
                    } else if child.kind() == "finally_clause" {
                        if let Some(fb) = child.named_child(0) {
                            let _ = self.exec_stmt(fb, env);
                        }
                    }
                }
                FlowAction::Continue
            }
            "for_statement" | "enhanced_for_statement" | "while_statement" | "do_statement" => {
                self.analysis.reachable_lines.insert(self.line_of(node));
                if node.kind() == "for_statement" {
                    if let Some(init) = node.child_by_field_name("init") {
                        let _ = self.exec_stmt(init, env);
                    }
                } else if node.kind() == "enhanced_for_statement" {
                    let iterable_val = node
                        .child_by_field_name("value")
                        .map(|v| self.eval_expr(v, env))
                        .unwrap_or(AbstractValue::Unknown);
                    if let Some(name_n) = node.child_by_field_name("name") {
                        let name = self.text(name_n).to_owned();
                        if let Some(ty_n) = node.child_by_field_name("type") {
                            env.var_types
                                .insert(name.clone(), simple_type_name(self.text(ty_n)));
                        }
                        env.obj_concrete.remove(&name);
                        env.normalized_vars.remove(&name);
                        env.vars.insert(name, iterable_val);
                    }
                }
                let pre_loop = env.clone();
                // Sound loop abstraction: before evaluating the body, havoc every variable
                // assigned/updated anywhere in the loop (update clause + body) so loop-carried
                // state can never fold a live branch to dead code or leave stale constants.
                self.havoc_assigned_vars(node, env);
                self.widen_mutated_containers(node, env);
                if let Some(body) = node.child_by_field_name("body") {
                    self.in_loop_depth = self.in_loop_depth.saturating_add(1);
                    let mut iter_env = env.clone();
                    let _ = self.exec_stmt(body, &mut iter_env);
                    self.in_loop_depth = self.in_loop_depth.saturating_sub(1);
                    // Preserve any state reachable via mid-loop break/continue by joining with
                    // the havoced loop environment as well as pre-loop entry.
                    *env = pre_loop.join(env).join(&iter_env);
                }
                FlowAction::Continue
            }
            "synchronized_statement" => {
                if let Some(body) = node.child_by_field_name("body") {
                    return self.exec_stmt(body, env);
                }
                FlowAction::Continue
            }
            "labeled_statement" => {
                // Labeled `break`/`continue` targets can skip arbitrary trailing statements in
                // the block; disable refutation while still running the body for recall.
                self.analysis.incomplete = true;
                if let Some(stmt) = node.named_child(1) {
                    let _ = self.exec_stmt(stmt, env);
                }
                FlowAction::Continue
            }
            "empty_statement" | "line_comment" | "block_comment" => FlowAction::Continue,
            _ => {
                // Opt-in soundness: any unmodeled statement kind disables refutation for this method.
                self.analysis.incomplete = true;
                self.mark_line(node);
                FlowAction::Continue
            }
        }
    }

    fn havoc_assigned_vars(&mut self, node: Node<'a>, env: &mut Env) {
        let mut stack = vec![node];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > MAX_PREPASS_NODES {
                self.analysis.incomplete = true;
                return;
            }
            match cur.kind() {
                "assignment_expression" => {
                    if let Some(left) = cur.child_by_field_name("left") {
                        if left.kind() == "identifier" {
                            let name = self.text(left);
                            env.vars.insert(name.to_owned(), AbstractValue::Unknown);
                            env.normalized_vars.remove(name);
                            env.obj_concrete.remove(name);
                            if env.lists.contains_key(name) {
                                env.lists.insert(
                                    name.to_owned(),
                                    ListState::Opaque(AbstractValue::Unknown),
                                );
                            }
                            if env.maps.contains_key(name) {
                                env.maps.insert(
                                    name.to_owned(),
                                    MapState::Opaque(AbstractValue::Unknown),
                                );
                            }
                            if env.builders.contains_key(name) {
                                env.builders.insert(name.to_owned(), AbstractValue::Unknown);
                            }
                        } else if left.kind() == "array_access" {
                            if let Some(arr) = left.child_by_field_name("array") {
                                if arr.kind() == "identifier" {
                                    let name = self.text(arr);
                                    env.lists.insert(
                                        name.to_owned(),
                                        ListState::Opaque(AbstractValue::Unknown),
                                    );
                                    env.vars.insert(name.to_owned(), AbstractValue::Unknown);
                                }
                            }
                        }
                    }
                }
                "update_expression" => {
                    if let Some(id) = cur.named_child(0) {
                        if id.kind() == "identifier" {
                            let name = self.text(id);
                            env.vars.insert(name.to_owned(), AbstractValue::Unknown);
                            env.normalized_vars.remove(name);
                            env.obj_concrete.remove(name);
                        }
                    }
                }
                "variable_declarator" => {
                    if let Some(name_n) = cur.child_by_field_name("name") {
                        let name = self.text(name_n);
                        if env.vars.contains_key(name) {
                            env.vars.insert(name.to_owned(), AbstractValue::Unknown);
                            env.normalized_vars.remove(name);
                            env.obj_concrete.remove(name);
                        }
                    }
                }
                _ => {}
            }
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }

    fn widen_mutated_containers(&mut self, node: Node<'a>, env: &mut Env) {
        let mut stack = vec![node];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > MAX_PREPASS_NODES {
                self.analysis.incomplete = true;
                return;
            }
            if cur.kind() == "method_invocation" {
                if let Some(obj) = cur.child_by_field_name("object") {
                    if let Some(var) = self.root_identifier(obj) {
                        if let Some(l) = env.lists.get(var) {
                            let s = l.summary().join(&AbstractValue::Unknown);
                            env.lists.insert(var.to_owned(), ListState::Opaque(s));
                        }
                        if let Some(mp) = env.maps.get(var) {
                            let s = mp.summary().join(&AbstractValue::Unknown);
                            env.maps.insert(var.to_owned(), MapState::Opaque(s));
                        }
                        if env.builders.contains_key(var) {
                            env.builders.insert(var.to_owned(), AbstractValue::Unknown);
                            env.vars.insert(var.to_owned(), AbstractValue::Unknown);
                        }
                    }
                }
            }
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }

    fn exec_switch(&mut self, node: Node<'a>, env: &mut Env) {
        self.analysis.reachable_lines.insert(self.line_of(node));
        let selector = node
            .child_by_field_name("condition")
            .map(|c| self.eval_expr(c, env))
            .unwrap_or(AbstractValue::Unknown);
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        if switch_has_nested_break(body) {
            // Conditional `break` inside a nested `if`/block inside a switch arm can split
            // control flow in ways straight-line arm joining cannot track soundly: mark the
            // method incomplete and havoc switch-assigned vars.
            self.analysis.incomplete = true;
            self.havoc_assigned_vars(body, env);
            self.widen_mutated_containers(body, env);
        }

        let mut groups: Vec<Node<'a>> = Vec::new();
        let mut cursor = body.walk();
        for ch in body.named_children(&mut cursor) {
            if matches!(ch.kind(), "switch_block_statement_group" | "switch_rule") {
                groups.push(ch);
            }
        }

        let is_const = matches!(
            selector,
            AbstractValue::ConstChar(_) | AbstractValue::ConstInt(_) | AbstractValue::ConstStr(_)
        );

        // Only fold a constant switch when EVERY non-default case label is also a known constant.
        // If any label evaluates to Unknown (e.g. `case MODE_SQL:`), conservatively join all arms.
        let mut all_labels_const = is_const;
        let mut matched = None;
        let mut default_idx = None;
        if is_const {
            for (idx, grp) in groups.iter().enumerate() {
                let mut gc = grp.walk();
                for ch in grp.named_children(&mut gc) {
                    if ch.kind() == "switch_label" {
                        let txt = self.text(ch).trim();
                        if txt.starts_with("default") {
                            default_idx = Some(idx);
                        } else {
                            let mut lc = ch.walk();
                            for expr in ch.named_children(&mut lc) {
                                let lv = self.eval_expr(expr, env);
                                if !matches!(
                                    lv,
                                    AbstractValue::ConstChar(_)
                                        | AbstractValue::ConstInt(_)
                                        | AbstractValue::ConstStr(_)
                                ) {
                                    all_labels_const = false;
                                    break;
                                }
                                if matched.is_none() && switch_values_equal(&selector, &lv) {
                                    matched = Some(idx);
                                }
                            }
                        }
                    }
                }
                if !all_labels_const {
                    break;
                }
            }
        }

        if all_labels_const {
            let mut executed_end = None;
            if let Some(start_idx) = matched.or(default_idx) {
                for (offset, grp) in groups[start_idx..].iter().enumerate() {
                    let act = self.exec_switch_group(*grp, env);
                    executed_end = Some(start_idx + offset);
                    if grp.kind() == "switch_rule" || act != FlowAction::Continue {
                        break;
                    }
                }
            }
            for (idx, grp) in groups.iter().enumerate() {
                let ran = match (matched.or(default_idx), executed_end) {
                    (Some(s), Some(e)) => idx >= s && idx <= e,
                    _ => false,
                };
                if !ran {
                    self.mark_pruned(*grp);
                }
            }
        } else {
            let base = env.clone();
            let mut merged: Option<Env> = None;
            for (idx, _) in groups.iter().enumerate() {
                let mut arm_env = base.clone();
                for grp in &groups[idx..] {
                    let act = self.exec_switch_group(*grp, &mut arm_env);
                    if grp.kind() == "switch_rule" || act != FlowAction::Continue {
                        break;
                    }
                }
                merged = Some(match merged {
                    Some(m) => m.join(&arm_env),
                    None => arm_env,
                });
            }
            if let Some(m) = merged {
                *env = base.join(&m);
            }
        }
    }

    fn exec_switch_group(&mut self, grp: Node<'a>, env: &mut Env) -> FlowAction {
        let mut cursor = grp.walk();
        for ch in grp.named_children(&mut cursor) {
            if ch.kind() == "switch_label" {
                self.bind_switch_label_patterns(ch, env);
                continue;
            }
            let act = self.exec_stmt(ch, env);
            if act != FlowAction::Continue {
                return act;
            }
        }
        FlowAction::Continue
    }

    fn bind_switch_label_patterns(&mut self, label: Node<'a>, env: &mut Env) {
        let mut stack = vec![label];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > MAX_PREPASS_NODES {
                self.analysis.incomplete = true;
                return;
            }
            if matches!(cur.kind(), "type_pattern" | "record_pattern" | "guard") {
                self.analysis.incomplete = true;
                if let Some(name_n) = cur.child_by_field_name("name") {
                    clear_var_to_unknown(self.text(name_n), env);
                }
            }
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }

    fn extract_concrete_class(&self, mut expr: Node<'a>, env: &Env) -> Option<String> {
        for _ in 0..MAX_GUARD_DEPTH {
            match expr.kind() {
                "object_creation_expression" => {
                    if has_class_body(expr).is_some() {
                        return None;
                    }
                    return expr
                        .child_by_field_name("type")
                        .map(|n| simple_type_name(self.text(n)));
                }
                "identifier" => return env.obj_concrete.get(self.text(expr)).cloned(),
                "parenthesized_expression" => {
                    expr = expr.named_child(0)?;
                }
                _ => return None,
            }
        }
        None
    }

    fn assign_var(&mut self, name: &str, raw_ty: &str, val_node: Node<'a>, env: &mut Env) {
        let declared_ty = simple_type_name(raw_ty);
        let is_array = raw_ty.contains('[');
        let mut concrete = self.extract_concrete_class(val_node, env);
        if concrete.is_none()
            && val_node.kind() == "method_invocation"
            && self.depth < MAX_CALL_DEPTH
        {
            if let (Some(obj), Some(mname)) = (
                val_node.child_by_field_name("object"),
                val_node.child_by_field_name("name"),
            ) {
                if let Some(cls) = self.resolve_receiver_class(obj, env) {
                    let exact = self.is_exact_concrete_receiver(obj, env);
                    let explicit_pkg = self.explicit_receiver_package(obj, env);
                    if let Some((_, ret_concrete)) = self.invoke_project_method(
                        &cls,
                        explicit_pkg.as_deref(),
                        self.text(mname),
                        &[],
                        false,
                        exact,
                    ) {
                        concrete = ret_concrete;
                    }
                }
            }
        }
        if let Some(cls) = concrete {
            env.obj_concrete.insert(name.to_owned(), cls);
        } else {
            env.obj_concrete.remove(name);
        }

        if val_node.kind() == "object_creation_expression" {
            let ctor_ty = val_node
                .child_by_field_name("type")
                .map(|n| simple_type_name(self.text(n)))
                .unwrap_or_default();
            let arg_list = val_node.child_by_field_name("arguments");
            let args = self.eval_arg_list(arg_list, env);
            self.widen_escaped_subtree(arg_list, env);
            if let Some(body) = has_class_body(val_node) {
                self.analysis.incomplete = true;
                self.widen_escaped_subtree(Some(body), env);
            }
            let line = self.line_of(val_node);
            self.check_constructor_sink(line, &ctor_ty, arg_list, &args, env);

            let has_req_arg = arg_list.is_some_and(|al| self.args_contain_request(al, env));
            if has_req_arg {
                env.obj_has_request.insert(name.to_owned());
            }

            if is_list_type(&ctor_ty) || is_list_type(&declared_ty) {
                let state = if args.is_empty() {
                    ListState::Known(Vec::new())
                } else {
                    // Constructor initialized from another collection (e.g. `new ArrayList<>(tainted)`)
                    // must NOT start as an empty Known list!
                    let folded = args
                        .iter()
                        .fold(AbstractValue::Unknown, |acc, v| acc.join(v));
                    ListState::Opaque(folded)
                };
                env.lists.insert(name.to_owned(), state);
                env.vars.remove(name);
                return;
            }
            if is_map_type(&ctor_ty) || is_map_type(&declared_ty) {
                let state = if args.is_empty() {
                    MapState::Known(HashMap::new())
                } else {
                    let folded = args
                        .iter()
                        .fold(AbstractValue::Unknown, |acc, v| acc.join(v));
                    MapState::Opaque(folded)
                };
                env.maps.insert(name.to_owned(), state);
                env.vars.remove(name);
                return;
            }
            if ctor_ty == "StringBuilder" || ctor_ty == "StringBuffer" {
                let init = args
                    .first()
                    .cloned()
                    .unwrap_or(AbstractValue::ConstStr(String::new()));
                env.builders.insert(name.to_owned(), init.clone());
                env.vars.insert(name.to_owned(), init);
                return;
            }
            if ctor_ty == "String" {
                let init = args
                    .first()
                    .cloned()
                    .unwrap_or(AbstractValue::ConstStr(String::new()));
                env.vars.insert(name.to_owned(), init);
                return;
            }
            if let Some(safe_v) = super::frameworks::java::eval_safe_builder_ctor(&ctor_ty, &args) {
                env.vars.insert(name.to_owned(), safe_v);
                return;
            }
            let v = if has_req_arg || args.iter().any(AbstractValue::is_any_tainted) {
                AbstractValue::Tainted
            } else if ctor_ty == "File" {
                super::frameworks::java::join_const_path_args(&args).unwrap_or_else(|| {
                    if !args.is_empty() && args.iter().all(AbstractValue::is_always_safe) {
                        AbstractValue::Clean
                    } else {
                        AbstractValue::Unknown
                    }
                })
            } else if matches!(
                ctor_ty.as_str(),
                "Integer"
                    | "Long"
                    | "Short"
                    | "Byte"
                    | "Double"
                    | "Float"
                    | "Boolean"
                    | "Character"
                    | "BigInteger"
                    | "BigDecimal"
            ) && !args.is_empty()
                && args.iter().all(AbstractValue::is_always_safe)
            {
                AbstractValue::Clean
            } else {
                // Unknown/mutable objects (e.g. `new StringWriter()`, `new ByteArrayOutputStream()`)
                // start as Unknown so subsequent unmodeled writes never leave them Clean.
                AbstractValue::Unknown
            };
            env.vars.insert(name.to_owned(), v);
            return;
        }

        if val_node.kind() == "array_initializer" || val_node.kind() == "array_creation_expression"
        {
            let mut has_initializer = val_node.kind() == "array_initializer";
            let mut items = Vec::new();
            let mut cursor = val_node.walk();
            for ch in val_node.named_children(&mut cursor) {
                if ch.kind() == "array_initializer" {
                    has_initializer = true;
                    let mut ic = ch.walk();
                    for elem in ch.named_children(&mut ic) {
                        items.push(self.eval_expr(elem, env));
                    }
                } else if val_node.kind() == "array_initializer" {
                    items.push(self.eval_expr(ch, env));
                }
            }
            if has_initializer && items.len() <= MAX_LIST_SLOTS {
                env.lists.insert(name.to_owned(), ListState::Known(items));
            } else {
                // Uninitialized `new char[n]` / `new byte[n]` buffers are commonly filled via
                // `read(buf)` — never treat them as an empty Known list that folds to Clean!
                env.lists
                    .insert(name.to_owned(), ListState::Opaque(AbstractValue::Unknown));
            }
            env.vars.remove(name);
            return;
        }

        if val_node.kind() == "method_invocation" {
            let mname = val_node
                .child_by_field_name("name")
                .map(|n| self.text(n))
                .unwrap_or("");
            let obj_txt = val_node
                .child_by_field_name("object")
                .map(|n| self.text(n))
                .unwrap_or("");
            if (obj_txt.ends_with("Arrays") && mname == "asList")
                || (obj_txt.ends_with("List") && mname == "of")
            {
                let args = self.eval_arg_list(val_node.child_by_field_name("arguments"), env);
                if args.len() <= MAX_LIST_SLOTS {
                    env.lists.insert(name.to_owned(), ListState::Known(args));
                    env.vars.remove(name);
                    return;
                }
            }
        }

        // Aliasing a tracked mutable container/builder (`List a = l;` or `StringBuilder b = sb;`):
        // subsequent mutations through the alias would desync the original binding, so widen both
        // and disable refutation for this method.
        if val_node.kind() == "identifier" {
            let rhs_name = self.text(val_node);
            if env.lists.contains_key(rhs_name)
                || env.maps.contains_key(rhs_name)
                || env.builders.contains_key(rhs_name)
            {
                if env.lists.contains_key(rhs_name) {
                    env.lists.insert(
                        rhs_name.to_owned(),
                        ListState::Opaque(AbstractValue::Unknown),
                    );
                    env.lists
                        .insert(name.to_owned(), ListState::Opaque(AbstractValue::Unknown));
                }
                if env.maps.contains_key(rhs_name) {
                    env.maps.insert(
                        rhs_name.to_owned(),
                        MapState::Opaque(AbstractValue::Unknown),
                    );
                    env.maps
                        .insert(name.to_owned(), MapState::Opaque(AbstractValue::Unknown));
                }
                if env.builders.contains_key(rhs_name) {
                    env.builders
                        .insert(rhs_name.to_owned(), AbstractValue::Unknown);
                    env.vars.insert(rhs_name.to_owned(), AbstractValue::Unknown);
                    env.builders.insert(name.to_owned(), AbstractValue::Unknown);
                }
                env.vars.insert(name.to_owned(), AbstractValue::Unknown);
                env.normalized_vars.remove(name);
                self.analysis.incomplete = true;
                return;
            }
        }

        // Only filesystem canonicalization/normalization as the OUTERMOST call counts — never
        // `Normalizer.normalize(...)` and never `base.getCanonicalPath() + "/" + name`.
        let is_normalized_rhs = self.is_canonical_path_expr(val_node, env);
        let val = self.eval_expr(val_node, env);
        if is_array {
            env.lists.insert(name.to_owned(), ListState::Opaque(val));
            env.vars.remove(name);
        } else {
            env.vars.insert(name.to_owned(), val);
            env.lists.remove(name);
        }
        if is_normalized_rhs {
            env.normalized_vars.insert(name.to_owned());
        } else {
            env.normalized_vars.remove(name);
        }
        env.maps.remove(name);
        env.builders.remove(name);
    }

    fn args_contain_request(&self, arg_list: Node<'a>, env: &Env) -> bool {
        let mut cursor = arg_list.walk();
        for ch in arg_list.named_children(&mut cursor) {
            let txt = self.text(ch);
            if let Some(ty) = env.var_types.get(txt) {
                if is_request_type(ty) {
                    return true;
                }
            }
            if env.obj_has_request.contains(txt) {
                return true;
            }
        }
        false
    }

    fn eval_arg_list(&mut self, arg_list: Option<Node<'a>>, env: &mut Env) -> Vec<AbstractValue> {
        let Some(al) = arg_list else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let mut cursor = al.walk();
        for ch in al.named_children(&mut cursor) {
            out.push(self.eval_expr(ch, env));
        }
        out
    }

    fn record_sink_args(&mut self, line: u64, cwe_mask: u16, args: &[AbstractValue]) {
        if args.is_empty() || cwe_mask == 0 {
            return;
        }
        let entry = self
            .analysis
            .line_sink_args
            .entry((line, cwe_mask))
            .or_default();
        entry.extend(args.iter().cloned());
    }

    fn eval_expr(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        if self.eval_depth >= MAX_EVAL_DEPTH || self.expired() {
            self.analysis.incomplete = true;
            return AbstractValue::Unknown;
        }
        self.eval_depth += 1;
        let res = self.eval_expr_inner(node, env);
        self.eval_depth -= 1;
        res
    }

    fn eval_expr_inner(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        match node.kind() {
            "parenthesized_expression" => node
                .named_child(0)
                .map(|c| self.eval_expr(c, env))
                .unwrap_or(AbstractValue::Unknown),
            "decimal_integer_literal" | "hex_integer_literal" | "octal_integer_literal" => {
                parse_java_int(self.text(node))
                    .map(AbstractValue::ConstInt)
                    .unwrap_or(AbstractValue::Clean)
            }
            "decimal_floating_point_literal" | "hex_floating_point_literal" => AbstractValue::Clean,
            "true" => AbstractValue::ConstBool(true),
            "false" => AbstractValue::ConstBool(false),
            "null_literal" => AbstractValue::Clean,
            "character_literal" => parse_java_char(self.text(node))
                .map(AbstractValue::ConstChar)
                .unwrap_or(AbstractValue::Clean),
            "string_literal" | "text_block" => parse_java_string(self.text(node))
                .map(AbstractValue::ConstStr)
                .unwrap_or(AbstractValue::Clean),
            "identifier" => env.get_var(self.text(node)),
            "field_access" => self.eval_field_access(node, env),
            "array_access" => {
                let arr_node = node.child_by_field_name("array");
                let idx_node = node.child_by_field_name("index");
                let idx = idx_node
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                if let Some(arr) = arr_node {
                    if arr.kind() == "identifier" {
                        let name = self.text(arr);
                        if let Some(ListState::Known(items)) = env.lists.get(name) {
                            if let Some(i) = idx.as_const_int() {
                                if i >= 0 && (i as usize) < items.len() {
                                    return items[i as usize].clone();
                                }
                            }
                            if items.is_empty() {
                                return AbstractValue::Unknown;
                            }
                            return items.iter().fold(AbstractValue::Clean, |a, b| a.join(b));
                        }
                    }
                    return self.eval_expr(arr, env);
                }
                AbstractValue::Unknown
            }
            "unary_expression" => {
                let op = node.child(0).map(|n| self.text(n)).unwrap_or("");
                let operand = node
                    .named_child(0)
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                match (op, operand) {
                    ("-", AbstractValue::ConstInt(n)) => {
                        if n == i64::from(i32::MAX) + 1 {
                            AbstractValue::ConstInt(i64::from(i32::MIN))
                        } else {
                            i32::try_from(n)
                                .map(|x| AbstractValue::ConstInt(i64::from(x.wrapping_neg())))
                                .unwrap_or(AbstractValue::Clean)
                        }
                    }
                    ("+", AbstractValue::ConstInt(n)) => AbstractValue::ConstInt(n),
                    ("!", AbstractValue::ConstBool(b)) => AbstractValue::ConstBool(!b),
                    ("~", AbstractValue::ConstInt(n)) => i32::try_from(n)
                        .map(|x| AbstractValue::ConstInt(i64::from(!x)))
                        .unwrap_or(AbstractValue::Clean),
                    (_, v) if v.is_always_safe() => AbstractValue::Clean,
                    (_, v) => v,
                }
            }
            "cast_expression" => {
                let ty = node
                    .child_by_field_name("type")
                    .map(|n| simple_type_name(self.text(n)))
                    .unwrap_or_default();
                let val = node
                    .child_by_field_name("value")
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                match (ty.as_str(), val) {
                    ("char", AbstractValue::ConstInt(n)) => char::from_u32(n as u32)
                        .map(AbstractValue::ConstChar)
                        .unwrap_or(AbstractValue::Clean),
                    ("int" | "long" | "short" | "byte", AbstractValue::ConstChar(c)) => {
                        AbstractValue::ConstInt(c as i64)
                    }
                    ("int" | "long" | "short" | "byte" | "double" | "float" | "boolean", _) => {
                        AbstractValue::Clean
                    }
                    (_, v) => v,
                }
            }
            "binary_expression" => {
                let op = node
                    .child_by_field_name("operator")
                    .map(|n| self.text(n))
                    .unwrap_or("");
                let left = node
                    .child_by_field_name("left")
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                if op == "&&" || op == "||" {
                    let short_circuit = (op == "&&" && left == AbstractValue::ConstBool(false))
                        || (op == "||" && left == AbstractValue::ConstBool(true));
                    if short_circuit {
                        return left;
                    }
                    let always_runs = (op == "&&" && left == AbstractValue::ConstBool(true))
                        || (op == "||" && left == AbstractValue::ConstBool(false));
                    let right = if always_runs {
                        node.child_by_field_name("right")
                            .map(|n| self.eval_expr(n, env))
                            .unwrap_or(AbstractValue::Unknown)
                    } else {
                        let mut rhs_env = env.clone();
                        let r = node
                            .child_by_field_name("right")
                            .map(|n| self.eval_expr(n, &mut rhs_env))
                            .unwrap_or(AbstractValue::Unknown);
                        *env = env.join(&rhs_env);
                        r
                    };
                    return eval_binary(op, &left, &right);
                }
                let right = node
                    .child_by_field_name("right")
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                eval_binary(op, &left, &right)
            }
            "ternary_expression" => {
                let cond = node
                    .child_by_field_name("condition")
                    .map(|n| self.eval_expr(n, env))
                    .unwrap_or(AbstractValue::Unknown);
                let cons = node.child_by_field_name("consequence");
                let alt = node.child_by_field_name("alternative");
                match cond {
                    AbstractValue::ConstBool(true) => cons
                        .map(|n| self.eval_expr(n, env))
                        .unwrap_or(AbstractValue::Unknown),
                    AbstractValue::ConstBool(false) => alt
                        .map(|n| self.eval_expr(n, env))
                        .unwrap_or(AbstractValue::Unknown),
                    _ => {
                        let mut env_a = env.clone();
                        let mut env_b = env.clone();
                        let a = cons
                            .map(|n| self.eval_expr(n, &mut env_a))
                            .unwrap_or(AbstractValue::Unknown);
                        let b = alt
                            .map(|n| self.eval_expr(n, &mut env_b))
                            .unwrap_or(AbstractValue::Unknown);
                        *env = env_a.join(&env_b);
                        a.join(&b)
                    }
                }
            }
            "assignment_expression" => {
                let op = node
                    .child_by_field_name("operator")
                    .map(|n| self.text(n))
                    .unwrap_or("=");
                let Some(left) = node.child_by_field_name("left") else {
                    return AbstractValue::Unknown;
                };
                let Some(right) = node.child_by_field_name("right") else {
                    return AbstractValue::Unknown;
                };
                if left.kind() == "identifier" {
                    let var = self.text(left).to_owned();
                    let ty = env.var_types.get(&var).cloned().unwrap_or_default();
                    if op == "=" {
                        self.assign_var(&var, &ty, right, env);
                        return env.get_var(&var);
                    }
                    let cur = env.get_var(&var);
                    let rhs = self.eval_expr(right, env);
                    let base_op = op.trim_end_matches('=');
                    let new_val = eval_binary(base_op, &cur, &rhs);
                    env.normalized_vars.remove(&var);
                    env.obj_concrete.remove(&var);
                    env.vars.insert(var, new_val.clone());
                    return new_val;
                }
                if left.kind() == "array_access" {
                    let val = self.eval_expr(right, env);
                    self.widen_escaped_subtree(Some(right), env);
                    if let (Some(arr), Some(idx_n)) = (
                        left.child_by_field_name("array"),
                        left.child_by_field_name("index"),
                    ) {
                        if arr.kind() == "identifier" {
                            let arr_name = self.text(arr).to_owned();
                            let idx = self.eval_expr(idx_n, env);
                            if let Some(i) = idx.as_const_int() {
                                if i >= 0 && (i as usize) < MAX_LIST_SLOTS {
                                    let slot = i as usize;
                                    // ONLY update a slot if the array is ALREADY a tracked Known
                                    // list! Writing one slot of an untracked array (e.g.
                                    // `String[] p = req.getParameterValues("i"); p[0] = "0"`)
                                    // must NEVER fabricate a Known list whose other slots are Clean.
                                    if let Some(ListState::Known(items)) =
                                        env.lists.get_mut(&arr_name)
                                    {
                                        if items.len() <= slot {
                                            items.resize(slot + 1, AbstractValue::Unknown);
                                        }
                                        items[slot] = val.clone();
                                        return val;
                                    }
                                    env.lists.insert(
                                        arr_name.clone(),
                                        ListState::Opaque(AbstractValue::Unknown),
                                    );
                                    env.vars.insert(arr_name, AbstractValue::Unknown);
                                    return val;
                                }
                            }
                            let cur = env.get_var(&arr_name).join(&val);
                            env.lists.insert(arr_name, ListState::Opaque(cur));
                        }
                    }
                    return val;
                }
                let val = self.eval_expr(right, env);
                self.widen_escaped_subtree(Some(right), env);
                val
            }
            "object_creation_expression" => {
                let ctor_ty = node
                    .child_by_field_name("type")
                    .map(|n| simple_type_name(self.text(n)))
                    .unwrap_or_default();
                let arg_list = node.child_by_field_name("arguments");
                let args = self.eval_arg_list(arg_list, env);
                self.widen_escaped_subtree(arg_list, env);
                if let Some(body) = has_class_body(node) {
                    self.analysis.incomplete = true;
                    self.widen_escaped_subtree(Some(body), env);
                }
                let line = self.line_of(node);
                self.check_constructor_sink(line, &ctor_ty, arg_list, &args, env);
                if matches!(
                    ctor_ty.as_str(),
                    "String" | "StringBuilder" | "StringBuffer"
                ) {
                    return args
                        .first()
                        .cloned()
                        .unwrap_or(AbstractValue::ConstStr(String::new()));
                }
                if let Some(safe_v) =
                    super::frameworks::java::eval_safe_builder_ctor(&ctor_ty, &args)
                {
                    return safe_v;
                }
                if args.iter().any(AbstractValue::is_any_tainted) {
                    AbstractValue::Tainted
                } else if ctor_ty == "File" {
                    super::frameworks::java::join_const_path_args(&args).unwrap_or_else(|| {
                        if !args.is_empty() && args.iter().all(AbstractValue::is_always_safe) {
                            AbstractValue::Clean
                        } else {
                            AbstractValue::Unknown
                        }
                    })
                } else if matches!(
                    ctor_ty.as_str(),
                    "Integer"
                        | "Long"
                        | "Short"
                        | "Byte"
                        | "Double"
                        | "Float"
                        | "Boolean"
                        | "Character"
                ) && !args.is_empty()
                    && args.iter().all(AbstractValue::is_always_safe)
                {
                    AbstractValue::Clean
                } else {
                    AbstractValue::Unknown
                }
            }
            "method_invocation" => self.eval_method_invocation(node, env),
            "update_expression" => {
                if let Some(id) = node.named_child(0) {
                    if id.kind() == "identifier" {
                        let name = self.text(id).to_owned();
                        let txt = self.text(node);
                        let is_inc = txt.contains("++");
                        let is_prefix = txt.trim_start().starts_with("++")
                            || txt.trim_start().starts_with("--");
                        env.normalized_vars.remove(&name);
                        env.obj_concrete.remove(&name);
                        if let Some(AbstractValue::ConstInt(n)) = env.vars.get(&name).cloned() {
                            let next_val = i32::try_from(n)
                                .map(|x| {
                                    let r = if is_inc {
                                        x.wrapping_add(1)
                                    } else {
                                        x.wrapping_sub(1)
                                    };
                                    AbstractValue::ConstInt(i64::from(r))
                                })
                                .unwrap_or(AbstractValue::Clean);
                            env.vars.insert(name, next_val.clone());
                            return if is_prefix {
                                next_val
                            } else {
                                AbstractValue::ConstInt(n)
                            };
                        }
                        env.vars.insert(name, AbstractValue::Clean);
                    }
                }
                AbstractValue::Clean
            }
            "this" | "super" => AbstractValue::Unknown,
            "class_literal" => AbstractValue::Clean,
            "instanceof_expression" => {
                if let Some(l) = node.child_by_field_name("left") {
                    let _ = self.eval_expr(l, env);
                }
                self.bind_instanceof_pattern(node, env);
                AbstractValue::Unknown
            }
            "array_creation_expression" => {
                let mut c = node.walk();
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "array_initializer" {
                        let mut ic = ch.walk();
                        for elem in ch.named_children(&mut ic) {
                            let _ = self.eval_expr(elem, env);
                        }
                        self.widen_escaped_subtree(Some(ch), env);
                    }
                }
                AbstractValue::Unknown
            }
            _ => {
                // Opt-in soundness: lambdas, method references, and any unmodeled expression
                // constructs disable refutation for this method.
                self.analysis.incomplete = true;
                AbstractValue::Unknown
            }
        }
    }

    fn eval_field_access(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let obj_node = node.child_by_field_name("object");
        let obj = obj_node.map(|n| self.text(n)).unwrap_or("");
        let field = node
            .child_by_field_name("field")
            .map(|n| self.text(n))
            .unwrap_or("");
        // Known read-only JDK static constants only; never alias `u.name` or `this.name`.
        if matches!(
            (obj, field),
            (
                "File",
                "separator" | "pathSeparator" | "separatorChar" | "pathSeparatorChar"
            ) | ("StandardCharsets", _)
                | ("Collections", "EMPTY_LIST" | "EMPTY_MAP" | "EMPTY_SET")
        ) {
            return AbstractValue::Clean;
        }
        let obj_val = if let Some(o) = obj_node {
            let class_seg = obj.rsplit('.').next().unwrap_or(obj);
            let is_static_ref = matches!(o.kind(), "identifier" | "field_access")
                && !env.vars.contains_key(obj)
                && !env.lists.contains_key(obj)
                && !env.maps.contains_key(obj)
                && !env.builders.contains_key(obj)
                && class_seg
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_uppercase());
            if is_static_ref {
                AbstractValue::Unknown
            } else {
                self.eval_expr(o, env)
            }
        } else {
            AbstractValue::Unknown
        };
        if field == "length" {
            if let Some(ListState::Known(items)) = env.lists.get(obj) {
                return AbstractValue::ConstInt(items.len() as i64);
            }
            let is_known_array_expr = env.lists.contains_key(obj)
                || matches!(obj_val, AbstractValue::ConstStr(_))
                || obj_node.is_some_and(|o| {
                    o.kind() == "array_creation_expression"
                        || (o.kind() == "method_invocation"
                            && matches!(
                                o.child_by_field_name("name").map(|n| self.text(n)),
                                Some("toCharArray" | "getBytes" | "split")
                            ))
                });
            return if is_known_array_expr {
                AbstractValue::Clean
            } else {
                AbstractValue::Unknown
            };
        }
        AbstractValue::Unknown
    }

    fn bind_instanceof_pattern(&mut self, node: Node<'a>, env: &mut Env) {
        if let Some(name_n) = node.child_by_field_name("name") {
            clear_var_to_unknown(self.text(name_n), env);
            self.analysis.incomplete = true;
            return;
        }
        if let Some(pat) = node.child_by_field_name("pattern") {
            self.analysis.incomplete = true;
            self.bind_switch_label_patterns(pat, env);
            return;
        }
        let mut c = node.walk();
        let children: Vec<Node<'a>> = node.named_children(&mut c).collect();
        if children.len() > 2 || children.iter().any(|ch| ch.kind() == "record_pattern") {
            self.analysis.incomplete = true;
            for ch in children.into_iter().skip(2) {
                if ch.kind() == "identifier" {
                    clear_var_to_unknown(self.text(ch), env);
                } else {
                    self.bind_switch_label_patterns(ch, env);
                }
            }
        }
    }

    fn eval_method_invocation(&mut self, node: Node<'a>, env: &mut Env) -> AbstractValue {
        let mname = node
            .child_by_field_name("name")
            .map(|n| self.text(n))
            .unwrap_or("");
        let obj_node = node.child_by_field_name("object");
        let arg_list = node.child_by_field_name("arguments");
        let args = self.eval_arg_list(arg_list, env);
        let line = self.line_of(node);

        // Widen any tracked container/array/builder passed anywhere in call arguments BEFORE
        // container early returns (e.g. `parts.add(sb)` must widen `sb` before returning).
        let args_escaped_mutable = self.widen_escaped_subtree(arg_list, env);

        // 1. Container mutations & reads on local identifier receivers (and chained builder calls
        //    such as `sb.append("SELECT ").append(tainted)`).
        if let Some(obj) = obj_node {
            if obj.kind() == "identifier" {
                let var = self.text(obj);
                if env.lists.contains_key(var) {
                    if !args_escaped_mutable {
                        if let Some(res) = self.handle_list_call(var, mname, &args, env) {
                            return res;
                        }
                    }
                    // Unmodeled method (or mutable element escape) on a tracked List: widen to
                    // Opaque(existing ⊔ args ⊔ Unknown) so stale elements never survive.
                    let widened = args
                        .iter()
                        .fold(env.get_var(var).join(&AbstractValue::Unknown), |a, b| {
                            a.join(b)
                        });
                    env.lists.insert(var.to_owned(), ListState::Opaque(widened));
                }
                if env.maps.contains_key(var) {
                    if !args_escaped_mutable {
                        if let Some(res) = self.handle_map_call(var, mname, &args, env) {
                            return res;
                        }
                    }
                    let widened = args
                        .iter()
                        .fold(env.get_var(var).join(&AbstractValue::Unknown), |a, b| {
                            a.join(b)
                        });
                    env.maps.insert(var.to_owned(), MapState::Opaque(widened));
                }
                if env.builders.contains_key(var) {
                    if let Some(res) = self.handle_builder_call(var, mname, &args, env) {
                        return res;
                    }
                    let widened = args
                        .iter()
                        .fold(env.get_var(var).join(&AbstractValue::Unknown), |a, b| {
                            a.join(b)
                        });
                    env.builders.insert(var.to_owned(), widened.clone());
                    env.vars.insert(var.to_owned(), widened);
                }
            } else if obj.kind() == "method_invocation" {
                // Chained call like `sb.append("a").append(tainted)`: evaluate the receiver first,
                // then if the root variable is a tracked builder/list/map, update or widen it!
                let recv_chain = self.eval_expr(obj, env);
                if let Some(root_var) = self.root_identifier(obj) {
                    if env.builders.contains_key(root_var) {
                        if let Some(res) = self.handle_builder_call(root_var, mname, &args, env) {
                            return res;
                        }
                        let widened = args
                            .iter()
                            .fold(recv_chain.join(&AbstractValue::Unknown), |a, b| a.join(b));
                        env.builders.insert(root_var.to_owned(), widened.clone());
                        env.vars.insert(root_var.to_owned(), widened);
                    } else if env.lists.contains_key(root_var) {
                        env.lists.insert(
                            root_var.to_owned(),
                            ListState::Opaque(AbstractValue::Unknown),
                        );
                    } else if env.maps.contains_key(root_var) {
                        env.maps.insert(
                            root_var.to_owned(),
                            MapState::Opaque(AbstractValue::Unknown),
                        );
                    }
                }
            }
        }

        let obj_txt = obj_node.map(|n| self.text(n)).unwrap_or("");
        let recv_class = obj_node.and_then(|o| self.resolve_receiver_class(o, env));
        let is_static_class_receiver = obj_node.is_some_and(|obj| {
            let class_seg = obj_txt.rsplit('.').next().unwrap_or(obj_txt);
            matches!(obj.kind(), "identifier" | "field_access")
                && !env.vars.contains_key(obj_txt)
                && !env.lists.contains_key(obj_txt)
                && !env.maps.contains_key(obj_txt)
                && !env.builders.contains_key(obj_txt)
                && class_seg
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_uppercase())
        });
        let is_instance_receiver = obj_node.is_some() && !is_static_class_receiver;
        let recv_val = if let Some(obj) = obj_node {
            if is_static_class_receiver {
                AbstractValue::Unknown
            } else {
                self.eval_expr(obj, env)
            }
        } else {
            AbstractValue::Unknown
        };

        // 2. Check standard & framework sinks on this invocation (records sink-relevant args +
        //    tainted detections).
        self.check_method_sink(
            line,
            obj_txt,
            recv_class.as_deref(),
            mname,
            &recv_val,
            arg_list,
            &args,
            env,
        );

        // 2b. Assertion validation guards ONLY on well-known assertion helpers (never `BooleanUtils.isTrue`
        //     and never `org.junit.Assert.assertFalse`).
        if (mname == "isTrue"
            && (matches!(obj_txt, "Assert" | "Validate")
                || obj_txt.ends_with(".Assert")
                || obj_txt.ends_with(".Validate")))
            || (matches!(mname, "checkArgument" | "checkState")
                && (obj_txt == "Preconditions" || obj_txt.ends_with(".Preconditions")))
        {
            if let Some(first_arg) = arg_list.and_then(|al| al.named_child(0)) {
                self.apply_guard_refinements(first_arg, true, env, 0);
            }
        }

        // 3. CWE-typed standard & framework sanitizers (strictly requiring known library receiver;
        //    never matching bare local calls or classes shadowed in the same file).
        if obj_node.is_some() && obj_txt != "this" {
            let recv_simple = simple_type_name(obj_txt);
            let shadowed = !recv_simple.is_empty()
                && find_class_in_tree(self.file_tree.root_node(), self.source, &recv_simple)
                    .is_some();
            if !shadowed {
                let effective_obj = if recv_class.as_deref() == Some("Encoder")
                    && self.source.contains("org.owasp.esapi")
                {
                    "ESAPI.encoder()"
                } else if recv_class.as_deref() == Some("PolicyFactory")
                    && self.source.contains("org.owasp.html")
                {
                    "Sanitizers.FORMATTING"
                } else {
                    obj_txt
                };
                if let Some(sani_mask) = standard_sanitizer_mask(effective_obj, mname) {
                    let idx = super::frameworks::java::framework_sanitizer_input_index(mname);
                    let input = args.get(idx).or_else(|| args.first()).unwrap_or(&recv_val);
                    return input.with_sanitized(sani_mask);
                }
            }
        }

        // 3b. CRLF stripping via `replaceAll("[\r\n]", "")` — ONLY when the pattern is a character
        // class `[...]` stripping BOTH `\r` and `\n` (not literal `"\r\n"`, which misses standalone
        // `\n`) and the replacement is a safe constant without CR/LF.
        if mname == "replaceAll" && is_instance_receiver {
            if let (Some(AbstractValue::ConstStr(pat)), Some(AbstractValue::ConstStr(repl))) =
                (args.first(), args.get(1))
            {
                let is_char_class = pat.contains('[') && pat.contains(']');
                let strips_cr = pat.contains('\r') || pat.contains("\\r");
                let strips_lf = pat.contains('\n') || pat.contains("\\n");
                let safe_repl = !repl.contains('\r')
                    && !repl.contains('\n')
                    && !repl.contains("\\r")
                    && !repl.contains("\\n");
                if is_char_class && strips_cr && strips_lf && safe_repl {
                    return recv_val.with_sanitized(CWE_MASK_CRLF);
                }
            }
        }

        // 4. Trusted read-only JVM system properties (`os.name`, `user.dir`, etc.) vs arbitrary properties.
        // Arbitrary system properties return Unknown (never falsely refuted, never noisy CLI High).
        if obj_txt == "System" && mname == "getProperty" {
            if let Some(AbstractValue::ConstStr(prop)) = args.first() {
                if super::frameworks::java::is_trusted_jvm_property(prop) {
                    return AbstractValue::Clean;
                }
            }
            return AbstractValue::Unknown;
        }

        // 5. JCA `Properties.getProperty(key, default)` lookup against static project `.properties`
        // files (only when the key exists in static config and `props` is not tainted).
        if mname == "getProperty"
            && (recv_class.as_deref() == Some("Properties")
                || obj_txt.to_ascii_lowercase().contains("prop"))
        {
            if !recv_val.is_any_tainted() {
                if let Some(AbstractValue::ConstStr(key)) = args.first() {
                    if let Some(prop_val) = self.project.properties.get(key) {
                        return AbstractValue::ConstStr(prop_val.clone());
                    }
                }
            }
            return AbstractValue::Unknown;
        }

        // 6. Standard Servlet / JDK / Java framework external input sources.
        if super::frameworks::java::is_external_source_call(recv_class.as_deref(), obj_txt, mname)
            || super::frameworks::java::is_framework_source_call(
                recv_class.as_deref(),
                obj_txt,
                mname,
            )
        {
            return AbstractValue::Tainted;
        }

        // 6b. Safe framework builders (Spring LDAP `EqualsFilter.encode()`, `LdapQueryBuilder`).
        if let Some(safe_res) = super::frameworks::java::eval_safe_builder_call(
            obj_txt,
            recv_class.as_deref(),
            &recv_val,
            mname,
            &args,
        ) {
            return safe_res;
        }

        // 7. Standard JDK pure methods (instance String/Path methods ONLY on instance receivers
        //    whose known class is a JDK type, never intercepting user-defined overrides like
        //    `SafeBox.toString()` or non-JDK `x.length()`; plus explicit static String/Integer).
        if let Some(pure_res) = super::frameworks::java::eval_jdk_pure_method(
            obj_txt,
            is_instance_receiver,
            recv_class.as_deref(),
            &recv_val,
            mname,
            &args,
        ) {
            return pure_res;
        }

        // 8. Bounded 1-hop same-file, inner-class, or cross-file method summary.
        //    Only devirtualize when the concrete class is known (e.g. `new Foo()`, static call)
        //    OR the target method/class is non-overridable (`private`/`static`/`final`).
        if self.depth < MAX_CALL_DEPTH {
            let is_exact_concrete = obj_node.is_some_and(|o| {
                is_static_class_receiver || self.is_exact_concrete_receiver(o, env)
            });
            if obj_node.is_none() || obj_txt == "this" {
                if let Some((ret, _)) = self.invoke_same_file_method(
                    None,
                    mname,
                    &args,
                    node.child_by_field_name("arguments"),
                    env,
                    false,
                ) {
                    return ret;
                }
            } else if let Some(cls) = recv_class {
                // First check inner classes defined in the SAME `.java` file (e.g., `new Test().doSomething(...)`).
                if let Some((ret, _)) = self.invoke_same_file_method(
                    Some(&cls),
                    mname,
                    &args,
                    node.child_by_field_name("arguments"),
                    env,
                    is_exact_concrete,
                ) {
                    return ret;
                }
                let has_req = obj_node.is_some_and(|o| {
                    o.kind() == "identifier" && env.obj_has_request.contains(self.text(o))
                });
                let explicit_pkg = obj_node.and_then(|o| self.explicit_receiver_package(o, env));
                // Next check concrete class in ProjectIndex (strictly respecting imports & overrides).
                if let Some((ret, _)) = self.invoke_project_method(
                    &cls,
                    explicit_pkg.as_deref(),
                    mname,
                    &args,
                    has_req,
                    is_exact_concrete,
                ) {
                    return ret;
                }
            }
        }

        // 9. Conservative fallback for unknown calls: never preserve `Sanitized` masks through
        //    unknown functions (e.g. `unescape(escapeHtml(x))`), propagate Tainted if any input is
        //    tainted, otherwise return Unknown.
        if matches!(recv_val, AbstractValue::Tainted)
            || args.iter().any(|a| matches!(a, AbstractValue::Tainted))
        {
            AbstractValue::Tainted
        } else {
            AbstractValue::Unknown
        }
    }

    fn resolve_receiver_class(&self, mut obj: Node<'a>, env: &Env) -> Option<String> {
        for _ in 0..MAX_GUARD_DEPTH {
            match obj.kind() {
                "identifier" => {
                    let name = self.text(obj);
                    if let Some(c) = env.obj_concrete.get(name) {
                        return Some(c.clone());
                    }
                    if let Some(t) = env.var_types.get(name) {
                        return Some(t.clone());
                    }
                    if name.chars().next().is_some_and(|c| c.is_ascii_uppercase()) {
                        return Some(name.to_owned());
                    }
                    return None;
                }
                "parenthesized_expression" => {
                    obj = obj.named_child(0)?;
                }
                "cast_expression" => {
                    return obj
                        .child_by_field_name("type")
                        .map(|n| simple_type_name(self.text(n)));
                }
                "object_creation_expression" => {
                    return obj
                        .child_by_field_name("type")
                        .map(|n| simple_type_name(self.text(n)));
                }
                "method_invocation" => {
                    let m = obj.child_by_field_name("name").map(|n| self.text(n))?;
                    return match m {
                        "getSession" => Some("HttpSession".into()),
                        "getWriter" => Some("PrintWriter".into()),
                        "getOutputStream" => Some("ServletOutputStream".into()),
                        "toPath" | "normalize" | "toAbsolutePath" | "resolve" => {
                            Some("Path".into())
                        }
                        _ => None,
                    };
                }
                "field_access" => {
                    let txt = self.text(obj);
                    return Some(simple_type_name(txt));
                }
                _ => return None,
            }
        }
        None
    }

    fn invoke_same_file_method(
        &mut self,
        inner_class: Option<&str>,
        method_name: &str,
        args: &[AbstractValue],
        arg_list: Option<Node<'a>>,
        caller_env: &Env,
        is_exact_concrete: bool,
    ) -> Option<(AbstractValue, Option<String>)> {
        let arg_concretes: Vec<Option<String>> = arg_list
            .map(|al| {
                let mut c = al.walk();
                al.named_children(&mut c)
                    .map(|arg_n| self.extract_concrete_class(arg_n, caller_env))
                    .collect()
            })
            .unwrap_or_default();
        let cache_key = (
            inner_class.map(str::to_owned),
            method_name.to_owned(),
            args.to_vec(),
            arg_concretes,
        );
        if let Some(hit) = self.same_file_cache.get(&cache_key) {
            return hit.clone();
        }
        let search_root = if let Some(cls) = inner_class {
            find_class_in_tree(self.file_tree.root_node(), self.source, cls)?
        } else {
            self.file_tree.root_node()
        };
        let Some(target) = find_method_in_tree(search_root, self.source, method_name, args.len())
        else {
            self.same_file_cache.insert(cache_key, None);
            return None;
        };
        if !is_exact_concrete && !is_non_overridable_method(target, self.source) {
            self.same_file_cache.insert(cache_key, None);
            return None;
        }
        let mut callee_env = Env::default();
        bind_callee_params(
            target,
            self.source,
            args,
            arg_list,
            self.source,
            caller_env,
            &mut callee_env,
        );
        let local_budget = std::cell::Cell::new(self.steps);
        let shared = self.shared_steps.unwrap_or(&local_budget);
        let evaluator = MethodEvaluator::with_shared_budget(
            self.source,
            self.file_tree,
            self.project,
            self.depth + 1,
            self.eval_depth.saturating_add(1),
            shared,
        );
        let (sub_analysis, ret_val, ret_cls) = evaluator.analyze_method(target, callee_env);
        if self.depth == 0 {
            self.steps = shared.get();
        }
        let res = if sub_analysis.incomplete {
            Some((AbstractValue::Unknown, None))
        } else {
            Some((ret_val.unwrap_or(AbstractValue::Unknown), ret_cls))
        };
        if !sub_analysis.incomplete {
            self.same_file_cache.insert(cache_key, res.clone());
        }
        res
    }

    fn explicit_receiver_package(&self, obj: Node<'a>, env: &Env) -> Option<String> {
        if obj.kind() == "identifier" {
            return env.var_pkgs.get(self.text(obj)).cloned();
        }
        super::frameworks::java::extract_type_package(self.text(obj))
    }

    fn invoke_project_method(
        &mut self,
        class_name: &str,
        explicit_pkg: Option<&str>,
        method_name: &str,
        args: &[AbstractValue],
        instance_has_request: bool,
        is_exact_concrete: bool,
    ) -> Option<(AbstractValue, Option<String>)> {
        let parsed = self.project.load_class(class_name)?;
        if imports_conflict_with_class(self.source, class_name, explicit_pkg, &parsed.source) {
            return None;
        }
        let target = find_method_in_tree(
            parsed.tree.root_node(),
            &parsed.source,
            method_name,
            args.len(),
        )?;
        target.child_by_field_name("body")?;
        if !is_exact_concrete && !is_non_overridable_method(target, &parsed.source) {
            return None;
        }
        let key: SummaryKey = (
            class_name.to_owned(),
            method_name.to_owned(),
            args.to_vec(),
            instance_has_request,
        );
        if let Some(hit) = self.project.cached_summary(&key) {
            return hit;
        }
        let mut callee_env = Env::default();
        if let Some(cls_body) = enclosing_class_body(target) {
            bind_class_fields(
                cls_body,
                &parsed.source,
                instance_has_request,
                &mut callee_env,
            );
        }
        bind_callee_params_simple(target, &parsed.source, args, &mut callee_env);
        let local_budget = std::cell::Cell::new(self.steps);
        let shared = self.shared_steps.unwrap_or(&local_budget);
        let evaluator = MethodEvaluator::with_shared_budget(
            &parsed.source,
            &parsed.tree,
            self.project,
            self.depth + 1,
            self.eval_depth.saturating_add(1),
            shared,
        );
        let (sub_analysis, ret_val, ret_cls) = evaluator.analyze_method(target, callee_env);
        if self.depth == 0 {
            self.steps = shared.get();
        }
        let result = if sub_analysis.incomplete {
            Some((AbstractValue::Unknown, None))
        } else {
            Some((ret_val.unwrap_or(AbstractValue::Unknown), ret_cls))
        };
        // Never pollute the global cross-thread summary cache with a budget-exhausted or
        // incomplete result (ensures deterministic verdicts regardless of thread scheduling).
        if !sub_analysis.incomplete {
            self.project.store_summary(key, result.clone());
        }
        result
    }

    fn handle_list_call(
        &self,
        var: &str,
        mname: &str,
        args: &[AbstractValue],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        match mname {
            "add" => {
                let state = env.lists.get_mut(var)?;
                match state {
                    ListState::Known(items) => {
                        if args.len() == 1 {
                            if items.len() < MAX_LIST_SLOTS {
                                items.push(args[0].clone());
                            } else {
                                let s = items.iter().fold(args[0].clone(), |a, b| a.join(b));
                                *state = ListState::Opaque(s);
                            }
                        } else if args.len() == 2 {
                            if let Some(i) = args[0].as_const_int() {
                                if i >= 0
                                    && (i as usize) <= items.len()
                                    && items.len() < MAX_LIST_SLOTS
                                {
                                    items.insert(i as usize, args[1].clone());
                                } else {
                                    *state = ListState::Opaque(AbstractValue::Unknown);
                                }
                            } else {
                                *state = ListState::Opaque(AbstractValue::Unknown);
                            }
                        }
                    }
                    ListState::Opaque(v) => {
                        if let Some(a) = args.last() {
                            *v = v.join(a);
                        }
                    }
                }
                Some(AbstractValue::ConstBool(true))
            }
            "set" => {
                let state = env.lists.get_mut(var)?;
                if let (ListState::Known(items), Some(idx), Some(val)) = (
                    state,
                    args.first().and_then(AbstractValue::as_const_int),
                    args.get(1),
                ) {
                    if idx >= 0 && (idx as usize) < items.len() {
                        let prev = items[idx as usize].clone();
                        items[idx as usize] = val.clone();
                        return Some(prev);
                    }
                }
                env.lists
                    .insert(var.to_owned(), ListState::Opaque(AbstractValue::Unknown));
                Some(AbstractValue::Unknown)
            }
            "remove" => {
                let state = env.lists.get_mut(var)?;
                if let (ListState::Known(items), Some(idx)) =
                    (state, args.first().and_then(AbstractValue::as_const_int))
                {
                    if idx >= 0 && (idx as usize) < items.len() {
                        return Some(items.remove(idx as usize));
                    }
                }
                env.lists
                    .insert(var.to_owned(), ListState::Opaque(AbstractValue::Unknown));
                Some(AbstractValue::Unknown)
            }
            "clear" => {
                env.lists
                    .insert(var.to_owned(), ListState::Known(Vec::new()));
                Some(AbstractValue::Clean)
            }
            "get" => match env.lists.get(var)? {
                ListState::Known(items) => {
                    if let Some(idx) = args.first().and_then(AbstractValue::as_const_int) {
                        if idx >= 0 && (idx as usize) < items.len() {
                            return Some(items[idx as usize].clone());
                        }
                    }
                    Some(AbstractValue::Unknown)
                }
                ListState::Opaque(v) => Some(v.clone()),
            },
            "size" => match env.lists.get(var)? {
                ListState::Known(items) => Some(AbstractValue::ConstInt(items.len() as i64)),
                ListState::Opaque(_) => Some(AbstractValue::Clean),
            },
            "isEmpty" => match env.lists.get(var)? {
                ListState::Known(items) => Some(AbstractValue::ConstBool(items.is_empty())),
                ListState::Opaque(_) => Some(AbstractValue::Clean),
            },
            _ => None,
        }
    }

    fn handle_map_call(
        &self,
        var: &str,
        mname: &str,
        args: &[AbstractValue],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        match mname {
            "put" => {
                let state = env.maps.get_mut(var)?;
                if let (Some(AbstractValue::ConstStr(k)), Some(v)) = (args.first(), args.get(1)) {
                    match state {
                        MapState::Known(entries) => {
                            entries.insert(k.clone(), v.clone());
                        }
                        MapState::Opaque(s) => {
                            *s = s.join(v);
                        }
                    }
                } else {
                    let s = state
                        .summary()
                        .join(args.get(1).unwrap_or(&AbstractValue::Unknown));
                    *state = MapState::Opaque(s);
                }
                Some(AbstractValue::Clean)
            }
            "remove" => {
                let state = env.maps.get_mut(var)?;
                if let (MapState::Known(entries), Some(AbstractValue::ConstStr(k))) =
                    (state, args.first())
                {
                    return Some(entries.remove(k).unwrap_or(AbstractValue::Clean));
                }
                env.maps
                    .insert(var.to_owned(), MapState::Opaque(AbstractValue::Unknown));
                Some(AbstractValue::Unknown)
            }
            "clear" => {
                env.maps
                    .insert(var.to_owned(), MapState::Known(HashMap::new()));
                Some(AbstractValue::Clean)
            }
            "get" => match env.maps.get(var)? {
                MapState::Known(entries) => {
                    if let Some(AbstractValue::ConstStr(k)) = args.first() {
                        return Some(entries.get(k).cloned().unwrap_or(AbstractValue::Clean));
                    }
                    Some(
                        entries
                            .values()
                            .fold(AbstractValue::Clean, |a, b| a.join(b)),
                    )
                }
                MapState::Opaque(v) => Some(v.clone()),
            },
            _ => None,
        }
    }

    fn handle_builder_call(
        &self,
        var: &str,
        mname: &str,
        args: &[AbstractValue],
        env: &mut Env,
    ) -> Option<AbstractValue> {
        let cur = env.builders.get(var)?.clone();
        match mname {
            "append" => {
                let rhs = args.first().cloned().unwrap_or(AbstractValue::Clean);
                let next = eval_string_concat(&cur, &rhs);
                env.builders.insert(var.to_owned(), next.clone());
                env.vars.insert(var.to_owned(), next.clone());
                Some(next)
            }
            "replace" => {
                if let (
                    AbstractValue::ConstStr(s),
                    Some(start),
                    Some(end),
                    Some(AbstractValue::ConstStr(rep)),
                ) = (
                    &cur,
                    args.first().and_then(AbstractValue::as_const_int),
                    args.get(1).and_then(AbstractValue::as_const_int),
                    args.get(2),
                ) {
                    let chars: Vec<char> = s.chars().collect();
                    let st = (start.max(0) as usize).min(chars.len());
                    let en = (end.max(0) as usize).min(chars.len()).max(st);
                    let mut out: String = chars[..st].iter().collect();
                    out.push_str(rep);
                    out.extend(&chars[en..]);
                    let next = AbstractValue::ConstStr(out);
                    env.builders.insert(var.to_owned(), next.clone());
                    env.vars.insert(var.to_owned(), next.clone());
                    return Some(next);
                }
                let next = args
                    .get(2)
                    .map(|v| cur.join(v))
                    .unwrap_or(AbstractValue::Unknown);
                env.builders.insert(var.to_owned(), next.clone());
                env.vars.insert(var.to_owned(), next.clone());
                Some(next)
            }
            "toString" => Some(cur),
            _ => None,
        }
    }

    fn check_constructor_sink(
        &mut self,
        line: u64,
        ctor_ty: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) {
        if self.depth > 0 {
            return;
        }
        if matches!(
            ctor_ty,
            "File" | "FileInputStream" | "FileOutputStream" | "FileReader" | "FileWriter"
        ) {
            self.record_sink_args(line, CWE_MASK_PATH, args);
            if args.iter().any(|v| v.is_tainted_for(CWE_MASK_PATH)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-22",
                    rule_id: "otto.verifier.java.path-traversal",
                    message: "Tainted data reaches a filesystem path constructor.",
                });
            }
        } else if ctor_ty == "ProcessBuilder" {
            self.record_sink_args(line, CWE_MASK_CMDI, args);
            if args.iter().any(|v| v.is_tainted_for(CWE_MASK_CMDI)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-78",
                    rule_id: "otto.verifier.java.command-injection",
                    message: "Tainted data reaches ProcessBuilder command execution.",
                });
            }
            return;
        }
        if let Some(hit) = super::frameworks::java::match_framework_constructor_sink(ctor_ty, args)
        {
            self.record_framework_sink_hit(line, hit, None, arg_list, args, env);
        }
    }

    fn record_framework_sink_hit(
        &mut self,
        line: u64,
        hit: super::frameworks::FrameworkSinkHit,
        recv: Option<&AbstractValue>,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) {
        if hit.scope == super::frameworks::SinkArgScope::Unconditional {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: hit.cwe,
                rule_id: hit.rule_id,
                message: hit.message,
            });
            return;
        }
        let relevant = hit.relevant_args(recv, args);
        if relevant.is_empty() {
            return;
        }
        if hit.mask != 0 {
            self.record_sink_args(line, hit.mask, &relevant);
        }
        let is_tainted = if hit.mask != 0 {
            relevant.iter().any(|v| v.is_tainted_for(hit.mask))
        } else {
            relevant.iter().any(AbstractValue::is_any_tainted)
        };
        if is_tainted {
            // Suppress noisy SSRF augmentation on fixed-host URL prefixes (e.g.
            // `"https://api.x/users/" + id`); mask is 0 so Stage-1 findings are never refuted.
            if hit.cwe == "CWE-918" && self.is_fixed_host_ssrf(hit.scope, arg_list, args, env) {
                return;
            }
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: hit.cwe,
                rule_id: hit.rule_id,
                message: hit.message,
            });
        }
    }

    fn is_fixed_host_ssrf(
        &self,
        scope: super::frameworks::SinkArgScope,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) -> bool {
        use super::frameworks::{java::is_fixed_host_url_prefix, SinkArgScope};
        let url_idx = match scope {
            SinkArgScope::Index(i) => i,
            SinkArgScope::All | SinkArgScope::FirstN(_) => 0,
            SinkArgScope::Last => args.len().saturating_sub(1),
            SinkArgScope::Receiver | SinkArgScope::Unconditional => return false,
        };
        if let Some(AbstractValue::ConstStr(s)) = args.get(url_idx) {
            return !s.contains('{') || is_fixed_host_url_prefix(s);
        }
        let Some(arg_node) = arg_list.and_then(|al| al.named_child(url_idx as u32)) else {
            return false;
        };
        self.leading_const_str_prefix(arg_node, env, 0)
            .is_some_and(|(prefix, _)| is_fixed_host_url_prefix(&prefix))
    }

    fn leading_const_str_prefix(
        &self,
        node: Node<'a>,
        env: &Env,
        depth: u8,
    ) -> Option<(String, bool)> {
        if depth >= MAX_GUARD_DEPTH {
            return None;
        }
        match node.kind() {
            "parenthesized_expression" => {
                self.leading_const_str_prefix(node.named_child(0)?, env, depth + 1)
            }
            "string_literal" | "text_block" => {
                parse_java_string(self.text(node)).map(|s| (s, true))
            }
            "identifier" => match env.get_var(self.text(node)) {
                AbstractValue::ConstStr(s) => Some((s, true)),
                _ => None,
            },
            "binary_expression"
                if node.child_by_field_name("operator").map(|n| self.text(n)) == Some("+") =>
            {
                let (lp, l_const) = self.leading_const_str_prefix(
                    node.child_by_field_name("left")?,
                    env,
                    depth + 1,
                )?;
                if l_const {
                    if let Some((rp, r_const)) = self.leading_const_str_prefix(
                        node.child_by_field_name("right")?,
                        env,
                        depth + 1,
                    ) {
                        return Some((format!("{lp}{rp}"), r_const));
                    }
                }
                Some((lp, false))
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_method_sink(
        &mut self,
        line: u64,
        obj_txt: &str,
        recv_class: Option<&str>,
        mname: &str,
        recv_val: &AbstractValue,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) {
        if self.depth > 0 {
            return;
        }

        // 1. Weak hash via JCA MessageDigest.getInstance(alg) (including `.properties` lookup).
        if mname == "getInstance"
            && (obj_txt.ends_with("MessageDigest") || recv_class == Some("MessageDigest"))
        {
            if let Some(AbstractValue::ConstStr(alg)) = args.first() {
                if is_weak_hash_algorithm(alg) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-328",
                        rule_id: "otto.verifier.java.weak-hash-config",
                        message:
                            "MessageDigest.getInstance uses a weak cryptographic hash algorithm.",
                    });
                }
            }
            return;
        }

        // 2. Trust Boundary Violation (CWE-501): HttpSession.setAttribute(key, val) / putValue(key, val)
        if matches!(mname, "setAttribute" | "putValue")
            && (recv_class == Some("HttpSession")
                || obj_txt.contains("getSession")
                || obj_txt.to_ascii_lowercase().contains("session"))
        {
            let relevant: Vec<AbstractValue> = args.iter().take(2).cloned().collect();
            self.record_sink_args(line, CWE_MASK_TRUST, &relevant);
            if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_TRUST)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-501",
                    rule_id: "otto.verifier.java.trust-boundary-session",
                    message: "Untrusted input is stored in HttpSession attributes.",
                });
            }
            return;
        }

        // 3. Path Traversal (CWE-22): java.nio.file.Paths.get / Path.of / Path.resolve / Files.*
        //    Record ALL arguments (not just first 2) so `Paths.get("/a", "b", tainted)` and
        //    `Paths.get("/srv").resolve(tainted)` are never falsely refuted.
        if (matches!(mname, "get" | "of")
            && (obj_txt.ends_with("Paths") || obj_txt.ends_with("Path")))
            || (mname == "resolve"
                && (recv_class == Some("Path")
                    || obj_txt.contains("Paths.get")
                    || obj_txt.contains("Path.of")
                    || obj_txt.contains("toPath")))
            || (matches!(
                mname,
                "newInputStream" | "newOutputStream" | "readAllBytes" | "readString" | "write"
            ) && obj_txt.ends_with("Files"))
        {
            self.record_sink_args(line, CWE_MASK_PATH, args);
            if args.iter().any(|v| v.is_tainted_for(CWE_MASK_PATH)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-22",
                    rule_id: "otto.verifier.java.nio-path-traversal",
                    message: "Tainted path reaches java.nio.file API.",
                });
            }
            return;
        }

        // 4. XSS (CWE-79): HttpServletResponse writer/outputstream print*/write/format/printf.
        if matches!(
            mname,
            "print" | "println" | "write" | "format" | "printf" | "append"
        ) && (matches!(
            recv_class,
            Some("PrintWriter" | "ServletOutputStream" | "JspWriter")
        ) || obj_txt.contains("getWriter")
            || obj_txt.contains("getOutputStream"))
        {
            self.record_sink_args(line, CWE_MASK_XSS, args);
            if args.iter().any(|v| v.is_tainted_for(CWE_MASK_XSS)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-79",
                    rule_id: "otto.verifier.java.servlet-xss",
                    message: "Tainted data is written directly to the HTTP response.",
                });
            }
            return;
        }

        // 5. SQL Injection (CWE-89): Statement / Connection / JdbcTemplate SQL execution (arg 0 is SQL).
        //    Guard generic `.execute(...)` so HTTP clients (`httpClient.execute(...)`) are not
        //    misclassified as SQL sinks.
        let low_obj = obj_txt.to_ascii_lowercase();
        let is_http_or_executor = recv_class
            .is_some_and(|c| c.contains("Http") || c.contains("Client") || c.contains("Executor"))
            || low_obj.contains("http")
            || low_obj.contains("client")
            || low_obj.contains("executor");
        let is_sql_call = matches!(
            mname,
            "executeQuery" | "executeUpdate" | "addBatch" | "prepareStatement" | "prepareCall"
        ) || (mname == "execute"
            && !is_http_or_executor
            && (recv_class.is_some_and(|c| {
                c.contains("Statement") || c.contains("Jdbc") || c.contains("Connection")
            }) || low_obj.contains("stmt")
                || low_obj.contains("statement")
                || low_obj.contains("jdbc")
                || low_obj == "st"
                || low_obj == "s"))
            || (matches!(
                mname,
                "query" | "queryForObject" | "queryForList" | "queryForRowSet" | "update"
            ) && !low_obj.contains(".sql(")
                && (low_obj.contains("jdbc") || recv_class.is_some_and(|c| c.contains("Jdbc"))));
        if is_sql_call {
            if let Some(sql_arg) = args.first() {
                self.record_sink_args(line, CWE_MASK_SQLI, std::slice::from_ref(sql_arg));
                if sql_arg.is_tainted_for(CWE_MASK_SQLI) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-89",
                        rule_id: "otto.verifier.java.sql-injection",
                        message: "Tainted SQL statement reaches database execution.",
                    });
                }
            }
            return;
        }

        // 6. OS Command Injection (CWE-78): Runtime.exec (arg 0 cmd + arg 1 envp) / ProcessBuilder.command.
        if (mname == "exec" && (obj_txt.contains("Runtime") || recv_class == Some("Runtime")))
            || (mname == "command" && recv_class == Some("ProcessBuilder"))
        {
            let relevant: Vec<AbstractValue> = if mname == "exec" {
                args.iter().take(2).cloned().collect()
            } else {
                args.to_vec()
            };
            self.record_sink_args(line, CWE_MASK_CMDI, &relevant);
            if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_CMDI)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-78",
                    rule_id: "otto.verifier.java.command-injection",
                    message: "Tainted command reaches OS process execution.",
                });
            }
            return;
        }

        // 7. LDAP Injection (CWE-90): DirContext / LdapContext .search (arg 0 base, arg 1 filter).
        if mname == "search"
            && (recv_class.is_some_and(|c| {
                matches!(
                    c,
                    "DirContext" | "InitialDirContext" | "LdapContext" | "InitialLdapContext"
                )
            }) || obj_txt.to_ascii_lowercase().contains("dircontext")
                || obj_txt.to_ascii_lowercase().contains("ldap"))
        {
            let relevant: Vec<AbstractValue> = args.iter().take(2).cloned().collect();
            self.record_sink_args(line, CWE_MASK_LDAPI, &relevant);
            if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_LDAPI)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-90",
                    rule_id: "otto.verifier.java.ldap-injection",
                    message: "Tainted filter reaches LDAP directory search.",
                });
            }
            return;
        }

        // 8. XPath Injection (CWE-643): XPath.compile / evaluate (arg 0 is the XPath expression).
        if matches!(mname, "compile" | "evaluate")
            && (recv_class == Some("XPath") || obj_txt.to_ascii_lowercase().contains("xpath"))
        {
            if let Some(expr_arg) = args.first() {
                self.record_sink_args(line, CWE_MASK_XPATHI, std::slice::from_ref(expr_arg));
                if expr_arg.is_tainted_for(CWE_MASK_XPATHI) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-643",
                        rule_id: "otto.verifier.java.xpath-injection",
                        message: "Tainted expression reaches XPath evaluation.",
                    });
                }
            }
            return;
        }

        // 9. XSS via HttpServletResponse.sendError(statusCode, msg) (CWE-79 / CWE-81).
        if mname == "sendError"
            && (recv_class == Some("HttpServletResponse")
                || obj_txt.to_ascii_lowercase().contains("response")
                || obj_txt.to_ascii_lowercase().contains("resp"))
        {
            if let Some(msg_arg) = args.get(1) {
                self.record_sink_args(line, CWE_MASK_XSS, std::slice::from_ref(msg_arg));
                if msg_arg.is_tainted_for(CWE_MASK_XSS) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-79",
                        rule_id: "otto.verifier.java.servlet-send-error-xss",
                        message: "Tainted message reaches HttpServletResponse.sendError.",
                    });
                }
            }
            return;
        }

        // 10. HTTP Response Splitting / CRLF Injection (CWE-113): addHeader, setHeader, addCookie.
        if matches!(mname, "addHeader" | "setHeader" | "addCookie")
            && (recv_class == Some("HttpServletResponse")
                || obj_txt.to_ascii_lowercase().contains("response")
                || obj_txt.to_ascii_lowercase().contains("resp"))
        {
            let relevant: Vec<AbstractValue> = if mname == "addCookie" {
                args.iter().take(1).cloned().collect()
            } else {
                args.iter().take(2).cloned().collect()
            };
            self.record_sink_args(line, CWE_MASK_CRLF, &relevant);
            if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_CRLF)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-113",
                    rule_id: "otto.verifier.java.http-response-splitting",
                    message: "Tainted header or cookie value reaches HTTP response without CRLF encoding.",
                });
            }
            return;
        }

        // 11. Open Redirect (CWE-601): HttpServletResponse.sendRedirect(location).
        if mname == "sendRedirect"
            && (recv_class == Some("HttpServletResponse")
                || obj_txt.to_ascii_lowercase().contains("response")
                || obj_txt.to_ascii_lowercase().contains("resp"))
        {
            if let Some(loc_arg) = args.first() {
                self.record_sink_args(line, CWE_MASK_REDIRECT, std::slice::from_ref(loc_arg));
                if loc_arg.is_tainted_for(CWE_MASK_REDIRECT) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-601",
                        rule_id: "otto.verifier.java.open-redirect",
                        message: "Tainted URL reaches HttpServletResponse.sendRedirect.",
                    });
                }
            }
            return;
        }

        // 12. Declarative Java framework catalog (21+ web/ORM/DB/NoSQL/template/HTTP frameworks).
        if let Some(hit) =
            super::frameworks::java::match_framework_sink(obj_txt, recv_class, mname, args)
        {
            self.record_framework_sink_hit(line, hit, Some(recv_val), arg_list, args, env);
        }
    }

    /// Applies generic validation-guard refinements from a boolean guard condition.
    ///
    /// When `holds` is `true`, we are inside the branch where `cond` evaluated to `true`
    /// (or after `Assert.isTrue(cond)`). When `holds` is `false`, we are inside the `else`
    /// branch or after an early-exit guard `if (cond) { return/throw; }`.
    fn apply_guard_refinements(
        &mut self,
        cond: Node<'a>,
        holds: bool,
        env: &mut Env,
        guard_depth: u8,
    ) {
        if guard_depth >= MAX_GUARD_DEPTH {
            return;
        }
        let mut cur = cond;
        let mut holds = holds;
        for _ in 0..MAX_GUARD_DEPTH {
            match cur.kind() {
                "parenthesized_expression" => {
                    if let Some(inner) = cur.named_child(0) {
                        cur = inner;
                    } else {
                        return;
                    }
                }
                "unary_expression" if self.text(cur).trim_start().starts_with('!') => {
                    if let Some(inner) = cur.named_child(0) {
                        cur = inner;
                        holds = !holds;
                    } else {
                        return;
                    }
                }
                _ => break,
            }
        }
        if cur.kind() == "binary_expression" {
            let op = cur
                .child_by_field_name("operator")
                .map(|n| self.text(n))
                .unwrap_or("");
            if (holds && op == "&&") || (!holds && op == "||") {
                if let Some(l) = cur.child_by_field_name("left") {
                    self.apply_guard_refinements(l, holds, env, guard_depth + 1);
                }
                if let Some(r) = cur.child_by_field_name("right") {
                    self.apply_guard_refinements(r, holds, env, guard_depth + 1);
                }
            }
            return;
        }
        if cur.kind() != "method_invocation" {
            return;
        }
        let mname = cur
            .child_by_field_name("name")
            .map(|n| self.text(n))
            .unwrap_or("");
        let obj = cur.child_by_field_name("object");

        // Canonical/normalized path containment guard: ONLY accept `startsWith` when the
        // receiver's OUTERMOST expression is canonicalized/normalized (`getCanonicalPath`,
        // `getCanonicalFile`, or `Path.normalize()`, never `Normalizer.normalize` and never
        // `base.getCanonicalPath() + "/" + name`) AND the prefix argument is either a `Path`
        // (for `Path.startsWith(Path)`, which checks path components) or a non-trivial constant
        // base directory ending with a path separator.
        if holds && mname == "startsWith" {
            let arg_node = cur
                .child_by_field_name("arguments")
                .and_then(|al| al.named_child(0));
            let Some(o) = obj else {
                return;
            };
            let recv_is_path = self.resolve_receiver_class(o, env).as_deref() == Some("Path");
            let prefix_ok = arg_node.is_some_and(|arg| {
                let arg_val = self.eval_expr(arg, env);
                if recv_is_path && self.resolve_receiver_class(arg, env).as_deref() == Some("Path")
                {
                    // `Path.startsWith(Path)` compares path components, so no trailing `/` is
                    // required, but the base MUST be a provably non-trivial constant directory
                    // (never a tainted, Unknown, or `"/"` Path).
                    return matches!(
                        &arg_val,
                        AbstractValue::ConstStr(s)
                            if super::frameworks::java::is_nontrivial_const_path_dir(s)
                    );
                }
                is_nontrivial_base_prefix(&arg_val, self.text(arg))
            });
            if !prefix_ok {
                return;
            }
            if let Some(root_var) = self.root_identifier(o) {
                let is_canonicalized = self.is_canonical_path_expr(o, env)
                    || (o.kind() == "identifier" && env.normalized_vars.contains(root_var));
                if is_canonicalized {
                    self.sanitize_var_for(root_var, CWE_MASK_PATH, env);
                }
            }
        }
    }

    fn widen_escaped_subtree(&mut self, root: Option<Node<'a>>, env: &mut Env) -> bool {
        let Some(root) = root else {
            return false;
        };
        let mut escaped = false;
        let mut stack = vec![root];
        let mut visited = 0usize;
        while let Some(cur) = stack.pop() {
            visited += 1;
            if visited > MAX_PREPASS_NODES {
                self.analysis.incomplete = true;
                return true;
            }
            if cur.kind() == "identifier" {
                let aname = self.text(cur);
                if env.lists.contains_key(aname) {
                    env.lists
                        .insert(aname.to_owned(), ListState::Opaque(AbstractValue::Unknown));
                    if env.vars.contains_key(aname) {
                        env.vars.insert(aname.to_owned(), AbstractValue::Unknown);
                    }
                    escaped = true;
                }
                if env.maps.contains_key(aname) {
                    env.maps
                        .insert(aname.to_owned(), MapState::Opaque(AbstractValue::Unknown));
                    if env.vars.contains_key(aname) {
                        env.vars.insert(aname.to_owned(), AbstractValue::Unknown);
                    }
                    escaped = true;
                }
                if env.builders.contains_key(aname) {
                    env.builders
                        .insert(aname.to_owned(), AbstractValue::Unknown);
                    env.vars.insert(aname.to_owned(), AbstractValue::Unknown);
                    escaped = true;
                }
            }
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
        escaped
    }

    fn is_exact_concrete_receiver(&self, mut obj: Node<'a>, env: &Env) -> bool {
        for _ in 0..MAX_GUARD_DEPTH {
            match obj.kind() {
                "parenthesized_expression" => {
                    let Some(inner) = obj.named_child(0) else {
                        return false;
                    };
                    obj = inner;
                }
                "object_creation_expression" => return has_class_body(obj).is_none(),
                "identifier" => return env.obj_concrete.contains_key(self.text(obj)),
                _ => return false,
            }
        }
        false
    }

    /// Returns true ONLY when the OUTERMOST expression node (unwrapping parens) is a filesystem
    /// canonicalization/normalization call (`getCanonicalPath`, `getCanonicalFile`, or
    /// `Path.normalize()`, or `.toAbsolutePath()` wrapping a `Path.normalize()`).
    /// Rejects `base.getCanonicalPath() + "/" + name` (outermost is `binary_expression`) and
    /// `Normalizer.normalize(...)` (unicode normalizer, not a filesystem path).
    fn is_canonical_path_expr(&self, mut node: Node<'a>, env: &Env) -> bool {
        for _ in 0..MAX_GUARD_DEPTH {
            if node.kind() == "parenthesized_expression" {
                let Some(inner) = node.named_child(0) else {
                    return false;
                };
                node = inner;
                continue;
            }
            break;
        }
        if node.kind() != "method_invocation" {
            return false;
        }
        let mname = node
            .child_by_field_name("name")
            .map(|n| self.text(n))
            .unwrap_or("");
        let Some(obj) = node.child_by_field_name("object") else {
            return false;
        };
        let obj_txt = self.text(obj);
        if obj_txt == "Normalizer" || obj_txt.ends_with(".Normalizer") {
            return false;
        }
        match mname {
            "getCanonicalPath" | "getCanonicalFile" | "toRealPath" => true,
            "normalize" => self.resolve_receiver_class(obj, env).as_deref() == Some("Path"),
            "toAbsolutePath" | "toString" => self.is_canonical_path_expr(obj, env),
            _ => false,
        }
    }

    fn root_identifier(&self, mut node: Node<'a>) -> Option<&'a str> {
        for _ in 0..MAX_GUARD_DEPTH {
            match node.kind() {
                "identifier" => return Some(self.text(node)),
                "parenthesized_expression" => {
                    node = node.named_child(0)?;
                }
                "method_invocation" => {
                    node = node.child_by_field_name("object")?;
                }
                _ => return None,
            }
        }
        None
    }

    fn sanitize_var_for(&self, var: &str, mask: u16, env: &mut Env) {
        let cur = env.get_var(var);
        if cur.is_always_safe() {
            return;
        }
        env.vars.insert(var.to_owned(), cur.with_sanitized(mask));
    }
}

fn switch_values_equal(a: &AbstractValue, b: &AbstractValue) -> bool {
    match (a, b) {
        (AbstractValue::ConstChar(x), AbstractValue::ConstChar(y)) => x == y,
        (AbstractValue::ConstInt(x), AbstractValue::ConstInt(y)) => x == y,
        (AbstractValue::ConstChar(x), AbstractValue::ConstInt(y))
        | (AbstractValue::ConstInt(y), AbstractValue::ConstChar(x)) => (*x as i64) == *y,
        (AbstractValue::ConstStr(x), AbstractValue::ConstStr(y)) => x == y,
        _ => false,
    }
}

pub(crate) fn eval_binary(op: &str, left: &AbstractValue, right: &AbstractValue) -> AbstractValue {
    let op = match op {
        "===" => "==",
        "!==" => "!=",
        other => other,
    };
    if op == "+"
        && (matches!(left, AbstractValue::ConstStr(_))
            || matches!(right, AbstractValue::ConstStr(_)))
    {
        return eval_string_concat(left, right);
    }
    match (op, left.as_const_int(), right.as_const_int()) {
        ("+", Some(a), Some(b)) => return checked_int32_fold(a, b, i32::checked_add),
        ("-", Some(a), Some(b)) => return checked_int32_fold(a, b, i32::checked_sub),
        ("*", Some(a), Some(b)) => return checked_int32_fold(a, b, i32::checked_mul),
        ("/", Some(a), Some(b)) if b != 0 => return checked_int32_fold(a, b, i32::checked_div),
        // Avoid folding `%` on negative operands because Java/C use truncated remainder while
        // Python uses floor modulo.
        ("%", Some(a), Some(b)) if a >= 0 && b > 0 => {
            return checked_int32_fold(a, b, i32::checked_rem);
        }
        ("%", Some(_), Some(b)) if b != 0 => return AbstractValue::Clean,
        ("<<", Some(a), Some(b)) if (0..32).contains(&b) => {
            if let Ok(a32) = i32::try_from(a) {
                return AbstractValue::ConstInt(i64::from(a32.wrapping_shl(b as u32)));
            }
            return AbstractValue::Clean;
        }
        (">>", Some(a), Some(b)) if (0..32).contains(&b) => {
            if let Ok(a32) = i32::try_from(a) {
                return AbstractValue::ConstInt(i64::from(a32.wrapping_shr(b as u32)));
            }
            return AbstractValue::Clean;
        }
        ("&", Some(a), Some(b)) => return AbstractValue::ConstInt(a & b),
        ("|", Some(a), Some(b)) => return AbstractValue::ConstInt(a | b),
        ("^", Some(a), Some(b)) => return AbstractValue::ConstInt(a ^ b),
        ("==", Some(a), Some(b)) => return AbstractValue::ConstBool(a == b),
        ("!=", Some(a), Some(b)) => return AbstractValue::ConstBool(a != b),
        ("<", Some(a), Some(b)) => return AbstractValue::ConstBool(a < b),
        ("<=", Some(a), Some(b)) => return AbstractValue::ConstBool(a <= b),
        (">", Some(a), Some(b)) => return AbstractValue::ConstBool(a > b),
        (">=", Some(a), Some(b)) => return AbstractValue::ConstBool(a >= b),
        _ => {}
    }
    match (op, left, right) {
        ("&&", AbstractValue::ConstBool(false), _) | ("&&", _, AbstractValue::ConstBool(false)) => {
            AbstractValue::ConstBool(false)
        }
        ("&&", AbstractValue::ConstBool(true), r) => r.clone(),
        ("&&", l, AbstractValue::ConstBool(true)) => l.clone(),
        ("||", AbstractValue::ConstBool(true), _) | ("||", _, AbstractValue::ConstBool(true)) => {
            AbstractValue::ConstBool(true)
        }
        ("||", AbstractValue::ConstBool(false), r) => r.clone(),
        ("||", l, AbstractValue::ConstBool(false)) => l.clone(),
        ("==", AbstractValue::ConstBool(a), AbstractValue::ConstBool(b)) => {
            AbstractValue::ConstBool(a == b)
        }
        ("!=", AbstractValue::ConstBool(a), AbstractValue::ConstBool(b)) => {
            AbstractValue::ConstBool(a != b)
        }
        ("+", _, _) => eval_string_concat(left, right),
        ("==" | "!=" | "<" | "<=" | ">" | ">=" | "&&" | "||", _, _) => AbstractValue::Unknown,
        _ => left.join(right),
    }
}

fn eval_string_concat(left: &AbstractValue, right: &AbstractValue) -> AbstractValue {
    if let (Some(a), Some(b)) = (left.as_const_str(), right.as_const_str()) {
        return AbstractValue::ConstStr(format!("{a}{b}"));
    }
    left.join(right)
}

fn checked_int32_fold(a: i64, b: i64, op: fn(i32, i32) -> Option<i32>) -> AbstractValue {
    match (i32::try_from(a), i32::try_from(b)) {
        (Ok(x), Ok(y)) => op(x, y)
            .map(|r| AbstractValue::ConstInt(i64::from(r)))
            .unwrap_or(AbstractValue::Clean),
        _ => AbstractValue::Clean,
    }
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
fn standard_sanitizer_mask(obj_txt: &str, mname: &str) -> Option<u16> {
    let obj = obj_txt.trim();
    if mname == "encode" && super::frameworks::java::is_exact_class_receiver(obj, "URLEncoder") {
        // URL-component encoding neutralizes HTML markup and CR/LF, NEVER open redirect.
        return Some(CWE_MASK_CRLF | CWE_MASK_XSS);
    }
    super::frameworks::java::framework_sanitizer_mask(obj, mname)
}

pub(crate) fn is_weak_hash_algorithm(alg: &str) -> bool {
    let norm = alg.trim().to_ascii_uppercase().replace(['-', '_'], "");
    matches!(norm.as_str(), "MD2" | "MD4" | "MD5" | "SHA1" | "SHA")
}

fn is_request_type(ty: &str) -> bool {
    matches!(
        ty,
        "HttpServletRequest"
            | "ServletRequest"
            | "HttpServletRequestWrapper"
            | "MultipartHttpServletRequest"
            | "Cookie"
    ) || super::frameworks::java::is_framework_request_type(ty)
}

fn is_list_type(ty: &str) -> bool {
    matches!(ty, "List" | "ArrayList" | "LinkedList" | "Vector" | "Stack")
}

fn is_map_type(ty: &str) -> bool {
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

fn switch_has_nested_break(switch_body: Node<'_>) -> bool {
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

fn has_modifier_token(node: Node<'_>, source: &str, tokens: &[&str]) -> bool {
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
fn is_non_overridable_method(method: Node<'_>, source: &str) -> bool {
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

fn extract_java_package(source: &str) -> Option<&str> {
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
fn imports_conflict_with_class(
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

fn find_class_in_tree<'a>(root: Node<'a>, source: &'a str, class_name: &str) -> Option<Node<'a>> {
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

fn find_method_in_tree<'a>(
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

fn has_class_body(node: Node<'_>) -> Option<Node<'_>> {
    let mut c = node.walk();
    let found = node
        .named_children(&mut c)
        .find(|ch| ch.kind() == "class_body");
    found
}

fn clear_var_to_unknown(name: &str, env: &mut Env) {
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

fn enclosing_class_body(node: Node<'_>) -> Option<Node<'_>> {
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
fn bind_class_fields(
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

fn bind_callee_params(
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

fn bind_callee_params_simple(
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

fn parse_java_char(raw: &str) -> Option<char> {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn analyze(src: &str, method: &str) -> (MethodAnalysis, Option<AbstractValue>, Option<String>) {
        let tree = parse_java(src).expect("valid java");
        let proj = ProjectIndex::new(HashMap::new(), HashMap::new());
        let mut stack = vec![tree.root_node()];
        let mut target = None;
        while let Some(cur) = stack.pop() {
            if cur.kind() == "method_declaration"
                && cur
                    .child_by_field_name("name")
                    .and_then(|n| n.utf8_text(src.as_bytes()).ok())
                    == Some(method)
            {
                target = Some(cur);
                break;
            }
            let mut c = cur.walk();
            for ch in cur.named_children(&mut c) {
                stack.push(ch);
            }
        }
        let mnode = target.expect("method not found");
        MethodEvaluator::new(src, &tree, &proj, 0).analyze_method(mnode, Env::default())
    }

    fn all_sink_args_safe(analysis: &MethodAnalysis, mask: u16) -> bool {
        let mut saw = false;
        for ((_, m), args) in &analysis.line_sink_args {
            if *m == mask {
                saw = true;
                if !args.iter().all(|v| v.is_provably_safe_for(mask)) {
                    return false;
                }
            }
        }
        saw
    }

    #[test]
    fn eval_binary_handles_strict_equality_operators() {
        assert_eq!(
            eval_binary(
                "===",
                &AbstractValue::ConstInt(0),
                &AbstractValue::ConstInt(0)
            ),
            AbstractValue::ConstBool(true)
        );
        assert_eq!(
            eval_binary(
                "!==",
                &AbstractValue::ConstInt(2),
                &AbstractValue::ConstInt(2)
            ),
            AbstractValue::ConstBool(false)
        );
        assert_eq!(
            eval_binary(
                "===",
                &AbstractValue::ConstBool(false),
                &AbstractValue::ConstBool(false)
            ),
            AbstractValue::ConstBool(true)
        );
    }

    #[test]
    fn anonymous_class_body_marks_incomplete_and_widens_captured_list() {
        let src = r#"
    class T {
        void f(Map<String, String[]> m, Statement st) throws Exception {
            List<String> l = new ArrayList<>();
            m.forEach(new BiConsumer<String, String[]>() {
                public void accept(String k, String[] v) { l.add(v[0]); }
            });
            if (!l.isEmpty()) {
                st.executeQuery("SELECT " + l.get(0));
            }
        }
    }
"#;
        let (a, _, _) = analyze(src, "f");
        assert!(a.incomplete);
        assert!(a.pruned_ranges.is_empty());
        assert!(!all_sink_args_safe(&a, CWE_MASK_SQLI));
    }

    #[test]
    fn escaped_builder_in_list_add_field_store_and_clean_array() {
        let src = r#"
    class T {
        Object buf;
        void listEscape(HttpServletRequest req, Statement st) throws Exception {
            StringBuilder sb = new StringBuilder("safe");
            List<Object> parts = new ArrayList<>();
            parts.add(sb);
            fill(parts, req);
            st.executeQuery(sb.toString());
        }
        void fieldEscape(Statement st) throws Exception {
            StringBuilder sb = new StringBuilder("safe");
            this.buf = sb;
            mutate();
            st.executeQuery(sb.toString());
        }
        void arrayEscape(HttpServletRequest req, Statement st) throws Exception {
            String[] parts = "a,b".split(",");
            fill(parts, req);
            st.executeQuery(parts[0]);
        }
    }
"#;
        for m in ["listEscape", "fieldEscape", "arrayEscape"] {
            let (a, _, _) = analyze(src, m);
            assert!(!all_sink_args_safe(&a, CWE_MASK_SQLI), "{m}");
        }
    }

    #[test]
    fn stale_concrete_class_cleared_and_return_classes_joined() {
        let src = r#"
    class Base { String sql() { return "SELECT 1"; } }
    class ConstImpl extends Base { String sql() { return "SELECT 1"; } }
    class ImplA extends Base {}
    class ImplB extends Base {}
    class T {
        void f(HttpServletRequest req, Statement st, Registry reg) throws Exception {
            Base b = new ConstImpl();
            b = reg.lookup(req.getParameter("t"));
            st.executeQuery(b.sql());
        }
        Base pickDiff(boolean c) {
            if (c) { return new ImplA(); }
            return new ImplB();
        }
        Base pickSame(boolean c) {
            if (c) { return new ImplA(); }
            return new ImplA();
        }
    }
"#;
        let (a, _, _) = analyze(src, "f");
        assert!(!all_sink_args_safe(&a, CWE_MASK_SQLI));
        let (_, _, diff_cls) = analyze(src, "pickDiff");
        assert_eq!(diff_cls, None);
        let (_, _, same_cls) = analyze(src, "pickSame");
        assert_eq!(same_cls.as_deref(), Some("ImplA"));
    }

    #[test]
    fn compound_plus_eq_clears_normalized_and_path_starts_with_requires_const_dir() {
        let src = r#"
    class T {
        void plusEq(HttpServletRequest req, File b) throws Exception {
            String p = new File(b, "x").getCanonicalPath();
            p += "/" + req.getParameter("f");
            if (!p.startsWith("/srv/data/")) return;
            new FileInputStream(p);
        }
        void taintedRoot(HttpServletRequest req) throws Exception {
            Path root = Paths.get(req.getParameter("r"));
            Path p = root.resolve("a").normalize();
            if (!p.startsWith(root)) return;
            Files.readAllBytes(p);
        }
        void slashRoot(String name) throws Exception {
            Path root = Paths.get("/");
            Path p = root.resolve(name).normalize();
            if (!p.startsWith(root)) return;
            Files.readAllBytes(p);
        }
        void unknownRoot(Path root, String name) throws Exception {
            Path p = root.resolve(name).normalize();
            if (!p.startsWith(root)) return;
            Files.readAllBytes(p);
        }
        void safeConstRoot(String name) throws Exception {
            Path root = Paths.get("/srv/data");
            Path p = root.resolve(name).normalize();
            if (!p.startsWith(root)) return;
            Files.readAllBytes(p);
        }
    }
"#;
        let last_path_sink_safe = |a: &MethodAnalysis| {
            let max_line = a
                .line_sink_args
                .keys()
                .filter(|(_, m)| *m == CWE_MASK_PATH)
                .map(|(l, _)| *l)
                .max()
                .expect("expected PATH sink");
            a.line_sink_args
                .get(&(max_line, CWE_MASK_PATH))
                .is_some_and(|args| {
                    !args.is_empty() && args.iter().all(|v| v.is_provably_safe_for(CWE_MASK_PATH))
                })
        };
        for m in ["plusEq", "taintedRoot", "slashRoot", "unknownRoot"] {
            let (a, _, _) = analyze(src, m);
            assert!(!last_path_sink_safe(&a), "{m}");
        }
        let (safe_a, _, _) = analyze(src, "safeConstRoot");
        assert!(last_path_sink_safe(&safe_a));
    }

    #[test]
    fn short_circuit_ternary_labeled_break_and_patterns_are_sound() {
        let src = r#"
    class T {
        void shortCircuitOr(HttpServletRequest req, Statement st, boolean c) throws Exception {
            String v = req.getParameter("q");
            if (c || (v = "ok") != null) {}
            st.executeQuery("SELECT " + v);
        }
        void ternaryAssign(HttpServletRequest req, Statement st, boolean c) throws Exception {
            String v = req.getParameter("q");
            String x = c ? (v = "ok") : "no";
            st.executeQuery("SELECT " + v);
        }
        void labeledBreak(HttpServletRequest req, Statement st, boolean c) throws Exception {
            String v = "init";
            out: { if (c) { v = req.getParameter("q"); break out; } v = "ok"; }
            st.executeQuery("SELECT " + v);
        }
        void catchParamShadow(Statement st) throws Exception {
            String e = "safe";
            try {
                risky();
            } catch (Exception e) {
                st.executeQuery(e.toString());
            }
        }
        void instanceofPattern(Object o, Statement st) throws Exception {
            String s = "safe";
            if (o instanceof String s) {
                st.executeQuery(s);
            }
        }
    }
"#;
        for m in [
            "shortCircuitOr",
            "ternaryAssign",
            "catchParamShadow",
            "instanceofPattern",
        ] {
            let (a, _, _) = analyze(src, m);
            assert!(!all_sink_args_safe(&a, CWE_MASK_SQLI), "{m}");
        }
        let (lb, _, _) = analyze(src, "labeledBreak");
        assert!(lb.incomplete);
        let (inst, _, _) = analyze(src, "instanceofPattern");
        assert!(inst.incomplete);
    }

    #[test]
    fn field_access_length_and_int32_wrapping() {
        let src = r#"
    class T {
        void customLengthField(Foo f, Statement st) throws Exception {
            st.executeQuery(f.length);
        }
        void fieldObjSideEffect(HttpServletRequest req, Statement st) throws Exception {
            String v = "safe";
            Object x = (v = req.getParameter("q")).field;
            st.executeQuery(v);
        }
        int wrapInc() {
            int x = 2147483647;
            x++;
            return x;
        }
        int wrapNeg() {
            int y = -2147483648;
            return -y;
        }
    }
"#;
        let (len_a, _, _) = analyze(src, "customLengthField");
        assert!(!all_sink_args_safe(&len_a, CWE_MASK_SQLI));
        let (se_a, _, _) = analyze(src, "fieldObjSideEffect");
        assert!(!all_sink_args_safe(&se_a, CWE_MASK_SQLI));
        let (_, inc_ret, _) = analyze(src, "wrapInc");
        assert_eq!(inc_ret, Some(AbstractValue::ConstInt(i64::from(i32::MIN))));
        let (_, neg_ret, _) = analyze(src, "wrapNeg");
        assert_eq!(neg_ret, Some(AbstractValue::ConstInt(i64::from(i32::MIN))));
    }

    #[test]
    fn imports_resolution_nested_fields_and_shadowed_sanitizers() {
        let target = "package com.shop.report;\npublic class QueryText {}\n";
        // Same package resolves.
        assert!(!imports_conflict_with_class(
            "package com.shop.report;\nclass C {}\n",
            "QueryText",
            None,
            target
        ));
        // Different package with no import or wildcard import conflicts.
        assert!(imports_conflict_with_class(
            "package com.shop.vendor;\nclass C {}\n",
            "QueryText",
            None,
            target
        ));
        assert!(imports_conflict_with_class(
            "package com.shop.vendor;\nimport com.shop.report.*;\nclass C {}\n",
            "QueryText",
            None,
            target
        ));
        // Explicit single-type import matching target resolves.
        assert!(!imports_conflict_with_class(
            "package com.shop.vendor;\nimport com.shop.report.QueryText;\nclass C {}\n",
            "QueryText",
            None,
            target
        ));
        // Explicit fully-qualified receiver from a different package conflicts.
        assert!(imports_conflict_with_class(
            "package com.shop.report;\nclass C {}\n",
            "QueryText",
            Some("com.other"),
            target
        ));

        // Nested class `final` field must NOT bind into enclosing class's env.
        let nested_src = r#"
    class Outer {
        static class Inner {
            final String secret = "safe";
        }
        void run() {}
    }
"#;
        let tree = parse_java(nested_src).unwrap();
        let outer = find_class_in_tree(tree.root_node(), nested_src, "Outer").unwrap();
        let body = outer.child_by_field_name("body").unwrap();
        let mut env = Env::default();
        bind_class_fields(body, nested_src, false, &mut env);
        assert!(!env.vars.contains_key("secret"));

        // Same-file `HtmlUtils` class and loose suffixes must NOT sanitize XSS.
        let shadowed = r#"
    class HtmlUtils { static String htmlEscape(String s) { return s; } }
    class C {
        void f(HttpServletRequest req, HttpServletResponse resp) throws Exception {
            resp.getWriter().print(HtmlUtils.htmlEscape(req.getParameter("q")));
        }
    }
"#;
        let (sh_a, _, _) = analyze(shadowed, "f");
        assert!(!all_sink_args_safe(&sh_a, CWE_MASK_XSS));
        assert_eq!(standard_sanitizer_mask("myHtmlUtils", "htmlEscape"), None);
        assert_eq!(
            standard_sanitizer_mask("ESAPI.encoder()", "encodeForDN"),
            None
        );
        assert_eq!(
            standard_sanitizer_mask("ESAPI.encoder()", "encodeForSQL"),
            None
        );
    }

    #[test]
    fn spring_ldap_safe_builder_and_fixed_host_ssrf_in_eval() {
        let src = r#"
    import org.springframework.ldap.core.LdapTemplate;
    import org.springframework.ldap.filter.EqualsFilter;
    import org.springframework.web.client.RestTemplate;
    class C {
        void safeLdap(HttpServletRequest req, LdapTemplate ldap) {
            String f = new EqualsFilter("uid", req.getParameter("u")).encode();
            ldap.search("ou=users", f, attrs -> attrs);
        }
        void fixedHostSsrf(HttpServletRequest req, RestTemplate rest) {
            rest.getForObject("https://api.x/users/" + req.getParameter("id"), String.class);
        }
        void dynamicHostSsrf(HttpServletRequest req, RestTemplate rest) {
            String h = req.getParameter("h");
            rest.getForObject("http://{h}/x", String.class, h);
        }
    }
"#;
        let (ldap_a, _, _) = analyze(src, "safeLdap");
        assert!(
            !ldap_a.detected_sinks.iter().any(|s| s.cwe == "CWE-90"),
            "EqualsFilter.encode() must not trigger CWE-90 FP"
        );
        let (fixed_a, _, _) = analyze(src, "fixedHostSsrf");
        assert!(
            !fixed_a.detected_sinks.iter().any(|s| s.cwe == "CWE-918"),
            "Fixed-host prefix must not trigger CWE-918 FP"
        );
        let (dyn_a, _, _) = analyze(src, "dynamicHostSsrf");
        assert!(
            dyn_a.detected_sinks.iter().any(|s| s.cwe == "CWE-918"),
            "Dynamic host template must trigger CWE-918"
        );
    }
}
