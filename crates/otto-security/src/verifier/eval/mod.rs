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

mod guess;
mod helpers;
mod java_calls;
mod java_config;
#[cfg(test)]
mod java_config_tests;
mod java_lists;
mod java_login;
mod java_paths;
mod java_private;
pub(crate) use java_private::share_private_values;
pub(crate) use java_rules::ConstantCache;
#[cfg(test)]
mod java_private_tests;
mod java_rules;
#[cfg(test)]
mod java_rules_tests;
mod java_secrets;
#[cfg(test)]
mod java_secrets_tests;
#[cfg(test)]
mod java_sinks_tests;
mod java_web;
mod java_wicket;
pub(crate) use guess::*;
use helpers::*;
pub(crate) use helpers::{
    is_nontrivial_base_prefix, is_weak_hash_algorithm, parse_java_int, parse_java_string,
    simple_type_name,
};

const MAX_LIST_SLOTS: usize = 64;
const MAX_CALL_DEPTH: u8 = 4;
const MAX_UNKNOWN_BRANCH_DEPTH: u8 = 4;
const MAX_EVAL_DEPTH: u16 = 160;
const MAX_GUARD_DEPTH: u8 = 64;
/// Deterministic per-method AST evaluation step budget (eliminates wall-clock jitter
/// while guaranteeing linear-time bounded analysis on pathological methods).
const MAX_TOP_LEVEL_STEPS: u32 = 1_500;
const MAX_HELPER_STEPS: u32 = 300;

/// Bitmask of CWE categories a value has been sanitized against.
pub(crate) const CWE_MASK_XSS: u32 = 1 << 0;
pub(crate) const CWE_MASK_SQLI: u32 = 1 << 1;
pub(crate) const CWE_MASK_CMDI: u32 = 1 << 2;
pub(crate) const CWE_MASK_LDAPI: u32 = 1 << 3;
pub(crate) const CWE_MASK_XPATHI: u32 = 1 << 4;
pub(crate) const CWE_MASK_PATH: u32 = 1 << 5;
pub(crate) const CWE_MASK_TRUST: u32 = 1 << 6;
pub(crate) const CWE_MASK_CRLF: u32 = 1 << 7;
pub(crate) const CWE_MASK_REDIRECT: u32 = 1 << 8;
pub(crate) const CWE_MASK_CODE: u32 = 1 << 9;
pub(crate) const CWE_MASK_DESER: u32 = 1 << 10;
pub(crate) const CWE_MASK_XXE: u32 = 1 << 11;
pub(crate) const CWE_MASK_ALL_INJECTION: u32 = CWE_MASK_XSS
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
/// Host of an outbound request. Only decides whether Otto reports SSRF itself: `cwe_to_mask` leaves
/// CWE-918 at 0, so an Opengrep SSRF finding is never refuted by it.
pub(crate) const CWE_MASK_SSRF: u32 = 1 << 12;
/// Marker: text the person who runs the program chose as a whole (C / C++ `argv[1]`).
pub(crate) const OPERATOR_INPUT: u32 = 1 << 24;
/// Marker: text the program's own user typed (C# `Console.ReadLine`, a desktop text box).
pub(crate) const LOCAL_INPUT: u32 = 1 << 25;
/// Marker: text read back from a database row.
pub(crate) const STORED_INPUT: u32 = 1 << 26;
/// Marker: a line of a file or of an answer from another server.
pub(crate) const FILE_INPUT: u32 = 1 << 30;
/// Marker: input added behind text of the program.
pub(crate) const JOINED_INPUT: u32 = 1 << 31;
/// Where the input came from stays known when it is mixed with unknown text.
const INPUT_ORIGIN: u32 = OPERATOR_INPUT | LOCAL_INPUT | STORED_INPUT | FILE_INPUT | JOINED_INPUT;
/// Not a data flow: the arguments recorded for this mask are Clean when the cookie flags are on.
pub(crate) const CWE_MASK_COOKIE: u32 = 1 << 17;
/// Marker for text escaped for a regular expression (`re.escape`, `Pattern.quote`).
pub(crate) const CWE_MASK_REGEX: u32 = 1 << 18;
/// Marker for the raw request line and headers, where the server already split the lines.
pub(crate) const RAW_HEADER: u32 = 1 << 19;
/// Went through `escapeXml`. Safe in XPath only between quotes.
pub(crate) const XML_ESCAPED: u32 = 1 << 23;
/// Class names loaded by reflection.
pub(crate) const CWE_MASK_REFLECTION: u32 = 1 << 29;

pub(crate) fn cwe_to_mask(cwe: &str) -> u32 {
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
        "CWE-614" => CWE_MASK_COOKIE,
        "CWE-470" => CWE_MASK_REFLECTION,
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
    Sanitized(u32),
    /// Unknown (non-tainted) input that passed through a CWE-specific sanitizer (provably safe
    /// ONLY for CWEs in mask, remains Unknown — never Tainted — for every other CWE!).
    SafeFor(u32),
    /// Derived from an untrusted external source (HTTP request, env, stream, etc.).
    Tainted,
    /// Conservative top value for unmodeled control/data flow — NEVER refutes a finding.
    Unknown,
}

impl AbstractValue {
    pub(crate) fn is_provably_safe_for(&self, cwe_mask: u32) -> bool {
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

    pub(crate) fn is_tainted_for(&self, cwe_mask: u32) -> bool {
        match self {
            Self::Tainted => true,
            Self::Sanitized(m) => cwe_mask == 0 || (*m & cwe_mask) != cwe_mask,
            _ => false,
        }
    }

    /// Tainted with no protection against any CWE; a check such as `!x.contains("..")` leaves only
    /// marker bits, which protect nothing on their own.
    pub(crate) fn is_unprotected(&self) -> bool {
        match self {
            Self::Tainted => true,
            Self::Sanitized(m) => m & (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF) == 0,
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
    pub(crate) fn with_sanitized(&self, mask: u32) -> Self {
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
            (Self::Unknown | Self::SafeFor(_), Self::Sanitized(m))
            | (Self::Sanitized(m), Self::Unknown | Self::SafeFor(_))
                if m & INPUT_ORIGIN != 0 =>
            {
                Self::Sanitized(m & INPUT_ORIGIN)
            }
            // Marker bits protect nothing, so the input is still there.
            (Self::Unknown, Self::Sanitized(_)) if other.is_unprotected() => Self::Tainted,
            (Self::Sanitized(_), Self::Unknown) if self.is_unprotected() => Self::Tainted,
            (Self::Unknown, Self::Sanitized(m)) | (Self::Sanitized(m), Self::Unknown)
                if super::go_safety::stays_input(*m) =>
            {
                Self::Sanitized(*m)
            }
            // What an unread function made of the input is still input next to other text.
            (Self::Unknown, Self::Sanitized(m)) | (Self::Sanitized(m), Self::Unknown)
                if m & (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF) == GUESSED =>
            {
                Self::Sanitized(GUESSED)
            }
            (Self::Unknown, _) | (_, Self::Unknown) => Self::Unknown,
            // Unknown text that only carries marker bits is still unknown text.
            (Self::SafeFor(marks), Self::Sanitized(_))
            | (Self::Sanitized(_), Self::SafeFor(marks))
                if marks & (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF) == 0
                    && !self.is_unprotected()
                    && !other.is_unprotected() =>
            {
                let input = if matches!(self, Self::Sanitized(_)) {
                    self
                } else {
                    other
                };
                Self::Unknown.join(input)
            }
            (Self::Sanitized(a), Self::Sanitized(b))
            | (Self::Sanitized(a), Self::SafeFor(b))
            | (Self::SafeFor(b), Self::Sanitized(a)) => {
                let mut both = a & b;
                // Next to escaped text a guess stays a guess, never a proof.
                let guess = |m: &u32| m & (CWE_MASK_ALL_INJECTION | CWE_MASK_SSRF) == GUESSED;
                if (guess(a) || guess(b)) && both & GUESSED != 0 {
                    return Self::Sanitized(both | GUESSED);
                }
                // One of two origins is still an origin.
                if a & INPUT_ORIGIN != 0 && b & INPUT_ORIGIN != 0 {
                    both |= (a | b) & INPUT_ORIGIN;
                }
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
    /// Variables validated against an explicit URL/host/redirect allowlist on the current branch
    /// (suppresses augmented SSRF / Open Redirect FPs without relaxing Stage-1 refutation).
    pub(crate) validated_url_vars: HashSet<String>,
    /// Variables holding (part of) the URL in another variable, and whether it is only the host.
    pub(crate) url_aliases: HashMap<String, (String, bool)>,
    /// Variables whose text starts with the address of the current page, and that text.
    pub(crate) page_text: HashMap<String, String>,
    /// Checks already made on the URL text a variable holds (`url_safety::url_facts`).
    pub(crate) url_facts: HashMap<String, u8>,
    /// Request fields (`req.query.id`) checked on this branch, and what for.
    pub(crate) field_checks: HashMap<String, u32>,
    /// `ok` in `ok, _ := regexp.MatchString(pattern, text)`, as `(text, pattern)`.
    pub(crate) pattern_results: HashMap<String, (String, String)>,
    /// Response variables whose content type was set to one browsers never render as HTML.
    pub(crate) plain_responses: HashSet<String>,
    /// Java lists holding a command whose program is fixed and does not run its arguments.
    pub(crate) fixed_programs: HashSet<String>,
    /// Java variables that may hold a view name with untrusted text behind `redirect:`.
    pub(crate) view_names: HashMap<String, Vec<java_web::ViewName>>,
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
        out.validated_url_vars = self
            .validated_url_vars
            .intersection(&other.validated_url_vars)
            .cloned()
            .collect();
        out.plain_responses = self
            .plain_responses
            .intersection(&other.plain_responses)
            .cloned()
            .collect();
        out.fixed_programs = self
            .fixed_programs
            .intersection(&other.fixed_programs)
            .cloned()
            .collect();
        out.view_names = self.view_names.clone();
        for (k, v) in &other.view_names {
            out.view_names.entry(k.clone()).or_default().extend(v);
        }
        for (k, v) in &self.page_text {
            if other.page_text.get(k) == Some(v) {
                out.page_text.insert(k.clone(), v.clone());
            }
        }
        for (k, v) in &self.field_checks {
            let both = v & other.field_checks.get(k).unwrap_or(&0);
            if both != 0 {
                out.field_checks.insert(k.clone(), both);
            }
        }
        for (k, v) in &self.pattern_results {
            if other.pattern_results.get(k) == Some(v) {
                out.pattern_results.insert(k.clone(), v.clone());
            }
        }
        for (k, v) in &self.url_facts {
            let both = v & other.url_facts.get(k).unwrap_or(&0);
            if both != 0 {
                out.url_facts.insert(k.clone(), both);
            }
        }
        for (k, v) in &self.url_aliases {
            if other.url_aliases.get(k) == Some(v) {
                out.url_aliases.insert(k.clone(), v.clone());
            }
        }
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
    constants: java_rules::ConstantCache,
}

type SummaryKey = (String, String, Vec<AbstractValue>, bool);
type MethodSummaryResult = Option<(AbstractValue, Option<String>)>;

/// Source text whose syntax trees are kept. Past it, classes are parsed again for every call.
const MAX_PARSED_SOURCE_BYTES: usize = 16 * 1024 * 1024;
const MAX_PREPASS_NODES: usize = 4_096;

/// Lightweight project-wide index of Java classes, interface implementations (CHA),
/// `.properties` configuration values, and memoized 1-hop method summaries.
pub(crate) struct ProjectIndex {
    pub(crate) classes: HashMap<String, PathBuf>,
    pub(crate) properties: HashMap<String, String>,
    cache: Mutex<HashMap<PathBuf, Arc<ParsedJavaFile>>>,
    summary_cache: Mutex<HashMap<SummaryKey, MethodSummaryResult>>,
    implementations: std::sync::OnceLock<HashMap<String, Vec<String>>>,
    /// Sinks in other files that untrusted data reached through a call.
    called_sinks: Mutex<Vec<(PathBuf, SinkObservation)>>,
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
            implementations: std::sync::OnceLock::new(),
            called_sinks: Mutex::new(Vec::new()),
        }
    }

    fn note_sinks(&self, class_name: &str, sinks: &[SinkObservation]) {
        let Some(path) = self.classes.get(class_name).filter(|_| !sinks.is_empty()) else {
            return;
        };
        if let Ok(mut guard) = self.called_sinks.lock() {
            guard.extend(sinks.iter().map(|s| (path.clone(), s.clone())));
        }
    }

    /// The sinks noted so far by file, in a fixed order.
    pub(crate) fn take_called_sinks(&self) -> HashMap<PathBuf, Vec<SinkObservation>> {
        let mut by_file: HashMap<PathBuf, Vec<SinkObservation>> = HashMap::new();
        if let Ok(mut guard) = self.called_sinks.lock() {
            for (path, sink) in guard.drain(..) {
                by_file.entry(path).or_default().push(sink);
            }
        }
        for sinks in by_file.values_mut() {
            sinks.sort_by_key(|s| (s.line, s.cwe, s.rule_id));
        }
        by_file
    }

    /// Project classes by the type they extend or implement, read on first use.
    pub(crate) fn implementations(&self) -> &HashMap<String, Vec<String>> {
        self.implementations
            .get_or_init(|| java_rules::read_implementations(&self.classes))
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
            if guard.len() < 65_536 {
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
        let parsed = Arc::new(ParsedJavaFile {
            source,
            tree,
            constants: Default::default(),
        });
        if let Ok(mut guard) = self.cache.lock() {
            if guard.values().map(|p| p.source.len()).sum::<usize>() < MAX_PARSED_SOURCE_BYTES {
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
    pub(crate) line_sink_args: HashMap<(u64, u32), Vec<AbstractValue>>,
    /// Standard sink observations with provably `Tainted` or weak-crypto arguments.
    pub(crate) detected_sinks: Vec<SinkObservation>,
    /// True if analysis hit its step/depth budget or encountered a syntax error.
    pub(crate) incomplete: bool,
    /// Whether every `return` seen gives back a hardened parser, factory or reader.
    pub(crate) returns_hardened: Option<bool>,
    /// Name -> whether every value assigned to it was a hardened parser, factory or reader.
    pub(crate) hardened_names: HashMap<String, bool>,
    /// Java view names with untrusted text behind `redirect:` or `forward:` that were returned.
    pub(crate) returned_views: Vec<java_web::ViewName>,
    /// Arguments of unqualified calls and values assigned to variables, by position in the file.
    pub(crate) private_args: HashMap<usize, Vec<AbstractValue>>,
    pub(crate) field_writes: HashMap<usize, AbstractValue>,
    /// (Line, CWE mask) of a sink -> whether every argument was a constant each time it ran.
    pub(crate) fixed_sinks: HashMap<(u64, u32), bool>,
    /// The same for sinks in methods run for their callers.
    pub(crate) helpers: HelperRuns,
    /// Some code was not looked at, so later values may be wrong.
    pub(crate) cut: bool,
    /// True if the analysis stopped early. `incomplete` also covers code it read but could not
    /// prove safe.
    pub(crate) out_of_budget: bool,
    /// Lines of Go code that only other files of the project can judge.
    pub(crate) go_questions: Vec<(u64, super::go_project::Question)>,
}

/// Same-class methods that were run with the values of their callers.
#[derive(Debug, Default)]
pub(crate) struct HelperRuns {
    pub(crate) sinks: HashMap<(u64, u32), bool>,
    /// (method, call)
    pub(crate) calls: HashSet<(String, usize)>,
}

impl MethodAnalysis {
    /// Every sink for `mask` on `line` only ever got constants. Unlike a sanitized value, a
    /// constant is certain even in a function with constructs the evaluator does not model.
    pub(crate) fn fixed_args_on_line(&self, line: u64, mask: u32) -> bool {
        let mut on_line = self
            .fixed_sinks
            .iter()
            .filter(|((l, m), _)| *l == line && m & mask != 0)
            .peekable();
        !self.cut && on_line.peek().is_some() && on_line.all(|(_, fixed)| *fixed)
    }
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
    /// Sinks reached here are reported. Off for calls that are only evaluated for their value.
    reports: bool,
    /// Inside a lambda or an anonymous class, where `return` does not leave the method.
    in_callback: bool,
    branch_depth: u8,
    eval_depth: u16,
    in_loop_depth: u8,
    /// Variables at the `break` and `continue` statements of each loop being run.
    jumps: Vec<Option<Env>>,
    steps: u32,
    shared_steps: Option<&'a std::cell::Cell<u32>>,
    same_file_cache: SameFileCache,
    /// Constants of the classes in this file, shared by the evaluators of its methods.
    constants: java_rules::ConstantCache,
    analysis: MethodAnalysis,
    return_val: Option<AbstractValue>,
    /// Three-state join for returned concrete class: `None` = no return seen yet,
    /// `Some(Some(cls))` = all returns agreed on exact `cls`, `Some(None)` = disagreed/unknown.
    return_concrete_class: Option<Option<String>>,
    /// Tracks OWASP-sound XXE hardening state for `DocumentBuilderFactory` / `SAXParserFactory` /
    /// `XMLInputFactory` and derived parsers.
    xxe_factories: helpers::JavaXxeFactoryState,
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
            reports: depth == 0,
            in_callback: false,
            branch_depth: 0,
            eval_depth: 0,
            in_loop_depth: 0,
            jumps: Vec::new(),
            steps: 0,
            shared_steps: None,
            same_file_cache: HashMap::new(),
            constants: Default::default(),
            analysis: MethodAnalysis::default(),
            return_val: None,
            return_concrete_class: None,
            xxe_factories: helpers::JavaXxeFactoryState::default(),
        }
    }

    /// Keeps the class constants in `constants`, which must belong to the same file.
    pub(crate) fn sharing(mut self, constants: &java_rules::ConstantCache) -> Self {
        self.constants = Arc::clone(constants);
        self
    }

    fn same_file(&self, depth: u8) -> Self {
        Self::new(self.source, self.file_tree, self.project, depth).sharing(&self.constants)
    }

    fn of_class(parsed: &'a ParsedJavaFile, project: &'a ProjectIndex, depth: u8) -> Self {
        Self::new(&parsed.source, &parsed.tree, project, depth).sharing(&parsed.constants)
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
        self.seed_enclosing_class_fields(method_node, &mut env);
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
                        let init_val = if is_numeric_type(&ty) || self.is_plain_value_type(&simple)
                        {
                            AbstractValue::Clean
                        } else if simple == "Cookie"
                            || is_annotated_src
                            || self.is_bound_parameter(method_node, child, &simple)
                        {
                            self.bound_input(method_node, child)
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
        self.seed_constant_fields(method_node, &mut env);
        self.seed_hardened_fields(method_node);
        if let Some(body) = method_node.child_by_field_name("body") {
            let _ = self.exec_stmt(body, &mut env);
        }
        (
            self.analysis,
            self.return_val,
            self.return_concrete_class.flatten(),
        )
    }

    /// Makes `static final String X = "…"` and numeric fields known unless a parameter hides them.
    fn seed_constant_fields(&self, method_node: Node<'a>, env: &mut Env) {
        let Some(class_body) = method_node.parent().filter(|p| p.kind() == "class_body") else {
            return;
        };
        for field in class_body.named_children(&mut class_body.walk()) {
            if field.kind() != "field_declaration" {
                continue;
            }
            let text = self.text(field);
            let is_static_final = text.contains("static") && text.contains("final ");
            let is_number = field
                .child_by_field_name("type")
                .is_some_and(|t| is_numeric_type(self.text(t)));
            for sub in field.named_children(&mut field.walk()) {
                let Some(name) = sub.child_by_field_name("name") else {
                    continue;
                };
                if is_number {
                    env.vars
                        .entry(self.text(name).to_owned())
                        .or_insert(AbstractValue::Clean);
                }
                let Some(value) = sub.child_by_field_name("value") else {
                    continue;
                };
                let key = self.text(name);
                if value.kind() != "string_literal" {
                    let used = is_static_final
                        && !is_number
                        && self.depth < MAX_CALL_DEPTH
                        && self.text(method_node).contains(key);
                    if let Some(known) =
                        used.then(|| self.class_constant(class_body, key)).flatten()
                    {
                        env.vars.entry(key.to_owned()).or_insert(known);
                    }
                    continue;
                }
                if !is_static_final && !self.unchanged_private_field(field, key) {
                    continue;
                }
                if value.kind() == "string_literal" {
                    if let Some(s) = super::frameworks::literal_text(self.text(value)) {
                        env.vars
                            .entry(self.text(name).to_owned())
                            .or_insert(AbstractValue::ConstStr(s));
                    }
                }
            }
        }
    }

    /// The command list handed to `new ProcessBuilder(…)`, `.command(…)` or `exec(String[])` names
    /// a fixed program that does not run its arguments.
    fn is_fixed_command(
        &mut self,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) -> bool {
        use super::frameworks::is_fixed_program;
        let Some(first) = arg_list.and_then(|al| al.named_child(0)) else {
            return false;
        };
        match first.kind() {
            "identifier" if args.len() == 1 => match env.lists.get(self.text(first)) {
                Some(ListState::Known(items)) => is_fixed_program(items),
                _ => env.fixed_programs.contains(self.text(first)),
            },
            "method_invocation" if args.len() == 1 => self.returns_fixed_command(first),
            "array_creation_expression" => {
                let Some(items) = first.child_by_field_name("value") else {
                    return false;
                };
                let mut scratch = env.clone();
                let nodes: Vec<Node<'a>> = items.named_children(&mut items.walk()).collect();
                let items: Vec<AbstractValue> = nodes
                    .into_iter()
                    .map(|n| self.eval_expr(n, &mut scratch))
                    .collect();
                is_fixed_program(&items)
            }
            _ => args.len() > 1 && is_fixed_program(args),
        }
    }

    fn seed_enclosing_class_fields(&self, method_node: Node<'a>, env: &mut Env) {
        let Some(class_body) = method_node.parent() else {
            return;
        };
        if class_body.kind() != "class_body" {
            return;
        }
        let mut cursor = class_body.walk();
        for ch in class_body.named_children(&mut cursor) {
            if ch.kind() != "field_declaration" {
                continue;
            }
            let raw_ty = ch
                .child_by_field_name("type")
                .map(|n| self.text(n).to_owned())
                .unwrap_or_default();
            if raw_ty.is_empty() {
                continue;
            }
            let simple = simple_type_name(&raw_ty);
            let pkg = super::frameworks::java::extract_type_package(&raw_ty);
            let mut fc = ch.walk();
            for sub in ch.named_children(&mut fc) {
                if sub.kind() == "variable_declarator" {
                    if let Some(name_n) = sub.child_by_field_name("name") {
                        let name = self.text(name_n).to_owned();
                        if !name.is_empty() {
                            env.var_types
                                .entry(name.clone())
                                .or_insert_with(|| simple.clone());
                            if let Some(ref p) = pkg {
                                env.var_pkgs.entry(name).or_insert_with(|| p.clone());
                            }
                        }
                    }
                }
            }
        }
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
                        let ty = match child.child_by_field_name("value") {
                            Some(value) if ty == "var" => self
                                .resolve_receiver_class(value, env)
                                .unwrap_or_else(|| ty.clone()),
                            _ => ty.clone(),
                        };
                        if !ty.is_empty() {
                            env.var_types.insert(name.clone(), ty);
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
                if self.in_callback {
                    if let Some(expr) = node.named_child(0) {
                        self.eval_expr(expr, env);
                    }
                    return FlowAction::Return;
                }
                if let Some(expr) = node.named_child(0) {
                    let concrete = self.extract_concrete_class(expr, env);
                    self.return_concrete_class = match (&self.return_concrete_class, concrete) {
                        (None, c) => Some(c),
                        (Some(Some(prev)), Some(cur)) if prev == &cur => Some(Some(cur)),
                        _ => Some(None),
                    };
                    self.note_returned(expr);
                    let val = self.eval_expr(expr, env);
                    self.check_returned(expr, &val, env);
                    self.return_val = Some(match &self.return_val {
                        Some(prev) => prev.join(&val),
                        None => val,
                    });
                }
                FlowAction::Return
            }
            "yield_statement" => self.run_yield(node, env),
            "break_statement" | "continue_statement" => {
                self.mark_line(node);
                if node.named_child_count() > 0 {
                    self.analysis.incomplete = true;
                }
                if let Some(seen) = self.jumps.last_mut() {
                    *seen = Some(seen.take().map_or_else(|| env.clone(), |e| e.join(env)));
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
                            (FlowAction::Break, FlowAction::Continue)
                                if !self.jumps.is_empty() && skips_the_round(node) =>
                            {
                                *env = env_else;
                                FlowAction::Continue
                            }
                            (FlowAction::Continue, FlowAction::Break)
                                if !self.jumps.is_empty() && skips_the_round(node) =>
                            {
                                *env = env_then;
                                FlowAction::Continue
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
                if let Some(parts) = self.body_that_runs_once(node) {
                    for part in parts {
                        let action = self.exec_stmt(part, env);
                        if action != FlowAction::Continue {
                            return action;
                        }
                    }
                    return FlowAction::Continue;
                }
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
                    self.jumps.push(None);
                    let _ = self.exec_stmt(body, &mut iter_env);
                    if let Some(jumped) = self.jumps.pop().flatten() {
                        iter_env = iter_env.join(&jumped);
                    }
                    self.in_loop_depth = self.in_loop_depth.saturating_sub(1);
                    // Preserve any state reachable via mid-loop break/continue by joining with
                    // the havoced loop environment as well as pre-loop entry.
                    *env = pre_loop.join(env).join(&iter_env);
                }
                if let Some(text) = self.text_with_checked_chars(node) {
                    env.mark_alphanumeric(text);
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
                            env.fixed_programs.remove(name);
                            env.forget_checks(name);
                            self.xxe_factories.clear_var(name);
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
                            self.xxe_factories.clear_var(name);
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
                            self.xxe_factories.clear_var(name);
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
                        let method = cur.child_by_field_name("name").map_or("", |n| self.text(n));
                        let args = cur
                            .child_by_field_name("arguments")
                            .map_or(0, |al| al.named_child_count());
                        if obj.kind() != "identifier"
                            || !java_rules::keeps_first_items(method, args)
                        {
                            env.fixed_programs.remove(var);
                        }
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
        let views = self.view_names(val_node, env);
        env.view_names.remove(name);
        if !views.is_empty() {
            env.view_names.insert(name.to_owned(), views);
        }
        env.note_url_alias(name, self.text(val_node));
        self.note_matcher(name, val_node, env);
        env.fixed_programs.remove(name);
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
            let line = self.line_of(val_node);
            self.check_constructor_sink(line, &ctor_ty, arg_list, &args, env);
            self.widen_escaped_subtree(arg_list, env);
            if let Some(body) = has_class_body(val_node) {
                self.analysis.incomplete = true;
                self.widen_escaped_subtree(Some(body), env);
            }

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
            let configured = self.configured_ctor(&ctor_ty, arg_list, &args);
            if ctor_ty == "StringBuilder" || ctor_ty == "StringBuffer" {
                let init = configured
                    .or_else(|| args.first().cloned())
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
            if let Some(value) = configured {
                env.vars.insert(name.to_owned(), value);
                return;
            }
            if let Some(safe_v) = super::frameworks::java::eval_safe_builder_ctor(&ctor_ty, &args) {
                env.vars.insert(name.to_owned(), safe_v);
                return;
            }
            let v = if let ("URL" | "URI", false, [text]) =
                (ctor_ty.as_str(), has_req_arg, args.as_slice())
            {
                if text.is_any_tainted() {
                    super::url_safety::parsed_url(text)
                } else {
                    AbstractValue::Unknown
                }
            } else if let (false, "File", Some(inside)) = (
                has_req_arg,
                ctor_ty.as_str(),
                java_paths::opened_file(&args),
            ) {
                inside
            } else if has_req_arg || args.iter().any(AbstractValue::is_any_tainted) {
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
            self.xxe_factories.clear_var(name);
            if self.branch_depth == 0
                && self.in_loop_depth == 0
                && is_safe_snakeyaml_ctor(val_node, self.source)
            {
                self.xxe_factories.mark_safe_yaml(name.to_owned());
            }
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

        if let Some(items) = self.copied_array(val_node, env) {
            env.lists.insert(name.to_owned(), ListState::Known(items));
            env.vars.remove(name);
            return;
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
        let inherits_safe_xml = val_node.kind() == "method_invocation"
            && val_node.child_by_field_name("name").is_some_and(|n| {
                matches!(
                    self.text(n),
                    "newDocumentBuilder" | "newSAXParser" | "getXMLReader"
                )
            })
            && val_node
                .child_by_field_name("object")
                .and_then(|o| self.root_identifier(o))
                .is_some_and(|id| self.xxe_factories.is_safe(id));
        let inherits_safe_xml = inherits_safe_xml
            || is_secure_xml_factory(self.text(val_node))
            || self.is_hardened_value(val_node);
        let transformer_factory = val_node
            .child_by_field_name("object")
            .filter(|_| self.text(val_node).contains(".newT"))
            .map(|o| self.text(o));
        let val = self.eval_expr(val_node, env);
        let unconditional = self.branch_depth == 0 && self.in_loop_depth == 0;
        self.xxe_factories.clear_var(name);
        let all_safe = self
            .analysis
            .hardened_names
            .entry(name.to_owned())
            .or_insert(true);
        *all_safe &= inherits_safe_xml;
        if unconditional && inherits_safe_xml {
            self.xxe_factories.mark_derived_safe(name.to_owned());
        }
        if unconditional && is_secure_xml_factory(self.text(val_node)) {
            self.xxe_factories.harden_transformer(name);
        }
        if let Some(factory) = transformer_factory.filter(|_| unconditional) {
            self.xxe_factories.inherit_transformer(factory, name);
        }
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
        // `StringBuilder b = new StringBuilder("x").append(y)`
        if matches!(declared_ty.as_str(), "StringBuilder" | "StringBuffer") {
            let text = env.get_var(name);
            env.builders.insert(name.to_owned(), text);
        }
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

    fn record_sink_args(&mut self, line: u64, cwe_mask: u32, args: &[AbstractValue]) {
        if args.is_empty() || cwe_mask == 0 {
            return;
        }
        let entry = self
            .analysis
            .line_sink_args
            .entry((line, cwe_mask))
            .or_default();
        entry.extend(args.iter().cloned());
        // A guess keeps quiet, but it proves nothing.
        if cwe_mask & GUESSED != 0 && args.iter().any(is_guess) {
            entry.push(AbstractValue::Tainted);
        }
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
                let right = self.in_xpath_quotes(node.child_by_field_name("left"), right);
                let value = eval_binary(op, &left, &right);
                self.joined_name(node, &left, &right, value)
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
                // `file = null;` carries no data to any sink.
                if right.kind() == "null_literal" {
                    self.record_sink_args(self.line_of(node), u32::MAX, &[AbstractValue::Clean]);
                }
                if left.kind() == "identifier" {
                    let var = self.text(left).to_owned();
                    let ty = env.var_types.get(&var).cloned().unwrap_or_default();
                    if op == "=" {
                        self.assign_var(&var, &ty, right, env);
                        let value = env.get_var(&var);
                        self.note_field_write(node, &value);
                        return value;
                    }
                    let cur = env.get_var(&var);
                    let rhs = self.eval_expr(right, env);
                    let base_op = op.trim_end_matches('=');
                    let new_val = eval_binary(base_op, &cur, &rhs);
                    env.normalized_vars.remove(&var);
                    env.note_url_alias(&var, "");
                    env.obj_concrete.remove(&var);
                    env.vars.insert(var, new_val.clone());
                    self.note_field_write(node, &new_val);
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
                self.note_field(left, &val, env);
                let written = if op == "=" {
                    val.clone()
                } else {
                    AbstractValue::Unknown
                };
                self.note_field_write(node, &written);
                val
            }
            "object_creation_expression" => {
                let ctor_ty = node
                    .child_by_field_name("type")
                    .map(|n| simple_type_name(self.text(n)))
                    .unwrap_or_default();
                let arg_list = node.child_by_field_name("arguments");
                let args = self.eval_arg_list(arg_list, env);
                let line = self.line_of(node);
                self.check_constructor_sink(line, &ctor_ty, arg_list, &args, env);
                // `new ProcessBuilder(cmd).start()` only reads the list.
                let only_read = ctor_ty == "ProcessBuilder"
                    && node.parent().is_some_and(|p| {
                        p.child_by_field_name("name").map(|n| self.text(n)) == Some("start")
                    });
                if !only_read {
                    self.widen_escaped_subtree(arg_list, env);
                }
                if let Some(body) = has_class_body(node) {
                    self.analysis.incomplete = true;
                    self.run_callback(body, env);
                    self.widen_escaped_subtree(Some(body), env);
                }
                if let Some(value) = self.configured_ctor(&ctor_ty, arg_list, &args) {
                    return value;
                }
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
                if let ("URL" | "URI", [text]) = (ctor_ty.as_str(), args.as_slice()) {
                    if text.is_any_tainted() {
                        return super::url_safety::parsed_url(text);
                    }
                }
                if let ("File", Some(inside)) = (ctor_ty.as_str(), java_paths::opened_file(&args)) {
                    inside
                } else if args.iter().any(AbstractValue::is_any_tainted) {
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
                let mut items = AbstractValue::Unknown;
                for ch in node.named_children(&mut c) {
                    if ch.kind() == "array_initializer" {
                        let mut ic = ch.walk();
                        for elem in ch.named_children(&mut ic) {
                            items = items.join(&self.eval_expr(elem, env));
                        }
                        self.widen_escaped_subtree(Some(ch), env);
                    }
                }
                if items.is_any_tainted() {
                    items
                } else {
                    AbstractValue::Unknown
                }
            }
            "switch_expression" => self.run_switch_value(node, env),
            "lambda_expression" => {
                self.analysis.incomplete = true;
                self.run_callback(node, env);
                AbstractValue::Unknown
            }
            _ => {
                // Opt-in soundness: method references and any unmodeled expression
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
            ) | ("StandardCharsets" | "Locale" | "java.util.Locale", _)
                | ("Collections", "EMPTY_LIST" | "EMPTY_MAP" | "EMPTY_SET")
        ) {
            return AbstractValue::Clean;
        }
        if obj == "this" {
            if let Some(value) = env.vars.get(&format!("this.{field}")) {
                return value.clone();
            }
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
                if let Some(value) = self.static_member_value(obj, field) {
                    return value;
                }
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
        // A field of an object built from the request.
        if obj_val.is_unprotected() {
            return AbstractValue::Tainted;
        }
        if is_guess(&obj_val) {
            return AbstractValue::Sanitized(GUESSED);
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
        if obj_node.is_some_and(|o| o.kind() == "class_literal")
            && matches!(
                mname,
                "getName" | "getSimpleName" | "getCanonicalName" | "getTypeName"
            )
        {
            return AbstractValue::Clean;
        }
        let arg_list = node.child_by_field_name("arguments");
        let mut args = self.eval_arg_list(arg_list, env);
        super::url_safety::whole_folder_args(mname, &mut args);
        // `new File(x).getName()`, `FilenameUtils.getName(x)`.
        if let ("getName" | "getFileName", Some(o)) = (mname, obj_node) {
            let whole = if args.is_empty()
                && matches!(
                    self.resolve_receiver_class(o, env).as_deref(),
                    Some("File" | "Path")
                ) {
                Some(self.eval_expr(o, env))
            } else if self.text(o).ends_with("FilenameUtils") {
                args.first().cloned()
            } else {
                None
            };
            if let Some(whole) = whole.filter(AbstractValue::is_any_tainted) {
                return AbstractValue::Tainted
                    .with_sanitized(super::url_safety::ONE_SEGMENT)
                    .join(&whole.with_sanitized(super::url_safety::ONE_SEGMENT));
            }
        }
        if mname == "toString"
            && args.len() == 1
            && obj_node.is_some_and(|o| is_numeric_type(self.text(o)))
        {
            return AbstractValue::Clean;
        }
        let line = self.line_of(node);
        self.note_private_call(node, &args);
        self.check_jndi_environment(line, mname, arg_list, &args);

        // Widen any tracked container/array/builder passed anywhere in call arguments BEFORE
        // container early returns (e.g. `parts.add(sb)` must widen `sb` before returning).
        let args_escaped_mutable = self.widen_escaped_subtree(arg_list, env);

        // 1. Container mutations & reads on local identifier receivers (and chained builder calls
        //    such as `sb.append("SELECT ").append(tainted)`).
        if let Some(obj) = obj_node {
            if obj.kind() == "identifier" {
                let var = self.text(obj);
                if env.lists.contains_key(var) {
                    if mname == "addAll" && args.len() == 1 {
                        let added =
                            self.listed_values(arg_list.and_then(|al| al.named_child(0)), env);
                        if let (Some(added), Some(ListState::Known(items))) =
                            (added, env.lists.get_mut(var))
                        {
                            if items.len() + added.len() <= MAX_LIST_SLOTS {
                                items.extend(added);
                                self.note_command_list(var, mname, 1, env);
                                return AbstractValue::ConstBool(true);
                            }
                        }
                    }
                    if let ("add", [.., word]) = (mname, args.as_slice()) {
                        // A fixed word cannot change the command this list may become.
                        self.record_sink_args(line, CWE_MASK_CMDI, std::slice::from_ref(word));
                    }
                    if !args_escaped_mutable {
                        if let Some(res) = self.handle_list_call(var, mname, &args, env) {
                            self.note_command_list(var, mname, args.len(), env);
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
                    self.note_command_list(var, mname, args.len(), env);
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

        let raw_args: Vec<&str> = arg_list
            .map(|al| {
                al.named_children(&mut al.walk())
                    .map(|n| self.text(n))
                    .collect()
            })
            .unwrap_or_default();
        env.note_content_type(obj_txt, mname, &args, &raw_args);
        self.note_java_call(node, recv_class.as_deref(), mname, &args, env);
        if let Some(obj) = obj_node {
            self.note_filled_arguments(obj, recv_class.as_deref(), mname, arg_list, &args, env);
        }
        if let Some(value) = self.eval_java_text_call(obj_node, mname, &recv_val, &args) {
            return value;
        }
        if mname == "group" && obj_node.is_some_and(|o| o.kind() == "identifier") {
            if let Some(part) = self.matched_group(obj_txt, &args, env) {
                return part;
            }
        }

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

        if obj_txt == "String" && mname == "format" {
            // `String.format(Locale, fmt, …)` puts the format second.
            let at = usize::from(!matches!(args.first(), Some(AbstractValue::ConstStr(_))));
            if let Some(fmt) = args.get(at) {
                return super::url_safety::eval_format(fmt, &args[at + 1..]);
            }
        }
        if mname == "formatted" && is_instance_receiver {
            return super::url_safety::eval_format(&recv_val, &args);
        }

        if let Some(value) = self.eval_library_call(
            obj_txt,
            recv_class.as_deref(),
            mname,
            &recv_val,
            &args,
            obj_node.is_some(),
            is_instance_receiver,
        ) {
            return value;
        }
        if let Some(value) =
            self.eval_path_call(node, recv_class.as_deref(), mname, &recv_val, &args)
        {
            return value;
        }

        if let Some(name) = self.archive_entry_name(recv_class.as_deref(), mname, obj_node) {
            return name;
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
        let map_class = recv_class.clone();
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
                if let Some(value) =
                    self.invoke_implementations(&cls, explicit_pkg.as_deref(), mname, &args)
                {
                    return value;
                }
                self.reach_implementations(&cls, mname, &args);
            }
        }

        if let Some(value) = self.built_uri(obj_node, mname, &recv_val, &args, env) {
            return value;
        }
        if !recv_val.is_any_tainted()
            && Self::is_stored_data_lookup(obj_txt, map_class.as_deref(), mname)
        {
            return AbstractValue::Unknown;
        }
        if let Some(value) = self.looked_up(obj_node, map_class.as_deref(), mname, &recv_val, &args)
        {
            return value;
        }

        self.unread_call(obj_node, mname, &recv_val, &args)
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
                        "get" | "of"
                            if obj.child_by_field_name("object").is_some_and(|o| {
                                matches!(
                                    self.text(o),
                                    "Paths" | "Path" | "java.nio.file.Paths" | "java.nio.file.Path"
                                )
                            }) =>
                        {
                            Some("Path".into())
                        }
                        "newDocumentBuilder" => Some("DocumentBuilder".into()),
                        "newSAXParser" => Some("SAXParser".into()),
                        "getXMLReader" | "createXMLReader" => Some("XMLReader".into()),
                        "newXPath" => Some("XPath".into()),
                        "newTransformer" => Some("Transformer".into()),
                        "newXsltCompiler" => Some("XsltCompiler".into()),
                        "getClass" => Some("Class".into()),
                        "getClassLoader" => Some("ClassLoader".into()),
                        "getModule" => Some("Module".into()),
                        // `XFactory.newInstance()`
                        "newInstance" | "newFactory" | "newDefaultInstance" => obj
                            .child_by_field_name("object")
                            .filter(|o| o.kind() == "identifier")
                            .map(|o| self.text(o))
                            .filter(|o| o.ends_with("Factory"))
                            .map(str::to_owned),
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
            inner_class
                .map(str::to_owned)
                .or_else(|| java_rules::enclosing_class_key(arg_list?)),
            method_name.to_owned(),
            args.to_vec(),
            arg_concretes,
        );
        if let Some(hit) = self.same_file_cache.get(&cache_key) {
            return hit.clone();
        }
        let root = self.file_tree.root_node();
        let target = match (inner_class, arg_list) {
            (Some(cls), _) => find_method_in_tree(
                find_class_in_tree(root, self.source, cls)?,
                self.source,
                method_name,
                args.len(),
            ),
            (None, Some(call)) => {
                java_rules::find_called_method(call, root, self.source, method_name, args.len())
            }
            (None, None) => find_method_in_tree(root, self.source, method_name, args.len()),
        };
        let Some(target) = target else {
            self.same_file_cache.insert(cache_key, None);
            return None;
        };
        // An override could return anything, so only untrusted data found here is used.
        let overridable = !is_exact_concrete && self.may_be_overridden(target, self.source);
        let steps_before = self.steps;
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
        let mut evaluator = MethodEvaluator::with_shared_budget(
            self.source,
            self.file_tree,
            self.project,
            self.depth + 1,
            self.eval_depth.saturating_add(1),
            shared,
        )
        .sharing(&self.constants);
        evaluator.reports = self.reports;
        let (mut sub_analysis, ret_val, ret_cls) = evaluator.analyze_method(target, callee_env);
        // A sink in a helper belongs to the caller that hands it untrusted data.
        self.analysis
            .detected_sinks
            .append(&mut sub_analysis.detected_sinks);
        if self.depth == 0 {
            self.steps = shared.get();
        }
        if overridable && !ret_val.as_ref().is_some_and(AbstractValue::is_unprotected) {
            self.steps = steps_before;
            self.same_file_cache.insert(cache_key, None);
            return None;
        }
        let res = if sub_analysis.incomplete && !overridable {
            Some((AbstractValue::Unknown, None))
        } else {
            Some((ret_val.unwrap_or(AbstractValue::Unknown), ret_cls))
        };
        if !sub_analysis.incomplete || overridable {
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
        if !is_exact_concrete && self.may_be_overridden(target, &parsed.source) {
            // An override could return anything, but untrusted data still reaches the sinks here.
            if !args.iter().any(AbstractValue::is_any_tainted) {
                return None;
            }
            let steps_before = self.steps;
            let found = self.invoke_project_method(
                class_name,
                explicit_pkg,
                method_name,
                args,
                instance_has_request,
                true,
            );
            self.steps = steps_before;
            return found.filter(|(value, _)| value.is_unprotected());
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
        let mut evaluator = MethodEvaluator::with_shared_budget(
            &parsed.source,
            &parsed.tree,
            self.project,
            self.depth + 1,
            self.eval_depth.saturating_add(1),
            shared,
        )
        .sharing(&parsed.constants);
        // Always on: the result is cached, so a later caller would not see these sinks.
        evaluator.reports = true;
        let (sub_analysis, ret_val, ret_cls) = evaluator.analyze_method(target, callee_env);
        self.project
            .note_sinks(class_name, &sub_analysis.detected_sinks);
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

    /// Sanitizers and property lookups of known libraries.
    #[allow(clippy::too_many_arguments)]
    fn eval_library_call(
        &self,
        obj_txt: &str,
        recv_class: Option<&str>,
        mname: &str,
        recv_val: &AbstractValue,
        args: &[AbstractValue],
        has_receiver: bool,
        is_instance_receiver: bool,
    ) -> Option<AbstractValue> {
        // 3. CWE-typed standard & framework sanitizers (strictly requiring known library receiver;
        //    never matching bare local calls or classes shadowed in the same file).
        if has_receiver && obj_txt != "this" {
            let recv_simple = simple_type_name(obj_txt);
            let shadowed = !recv_simple.is_empty()
                && find_class_in_tree(self.file_tree.root_node(), self.source, &recv_simple)
                    .is_some();
            if !shadowed {
                let effective_obj =
                    if recv_class == Some("Encoder") && self.source.contains("org.owasp.esapi") {
                        "ESAPI.encoder()"
                    } else if recv_class == Some("PolicyFactory")
                        && self.source.contains("org.owasp.html")
                    {
                        "Sanitizers.FORMATTING"
                    } else {
                        obj_txt
                    };
                if let Some(sani_mask) = standard_sanitizer_mask(effective_obj, mname) {
                    let idx = super::frameworks::java::framework_sanitizer_input_index(mname);
                    let input = args.get(idx).or_else(|| args.first()).unwrap_or(recv_val);
                    return Some(input.with_sanitized(sani_mask));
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
                    return Some(recv_val.with_sanitized(CWE_MASK_CRLF));
                }
                let kept = super::url_safety::kept_only_mask(pat, repl);
                if kept != 0 {
                    return Some(recv_val.with_sanitized(kept));
                }
            }
        }

        // 4. Trusted read-only JVM system properties (`os.name`, `user.dir`, etc.) vs arbitrary properties.
        // Arbitrary system properties return Unknown (never falsely refuted, never noisy CLI High).
        if obj_txt == "System" && mname == "getProperty" {
            if let Some(AbstractValue::ConstStr(prop)) = args.first() {
                if super::frameworks::java::is_trusted_jvm_property(prop) {
                    return Some(AbstractValue::Clean);
                }
            }
            return Some(AbstractValue::Unknown);
        }

        // 5. JCA `Properties.getProperty(key, default)` lookup against static project `.properties`
        // files (only when the key exists in static config and `props` is not tainted).
        if mname == "getProperty"
            && (recv_class == Some("Properties") || obj_txt.to_ascii_lowercase().contains("prop"))
        {
            if !recv_val.is_any_tainted() {
                if let Some(AbstractValue::ConstStr(key)) = args.first() {
                    if let Some(prop_val) = self.project.properties.get(key) {
                        return Some(AbstractValue::ConstStr(prop_val.clone()));
                    }
                }
            }
            return Some(AbstractValue::Unknown);
        }
        None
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
                // A prefix check counts only next to a `..` check, which may come after it.
                if guard_depth == 0 && self.text(cur).contains("startsWith") {
                    if let Some(l) = cur.child_by_field_name("left") {
                        self.apply_guard_refinements(l, holds, env, 1);
                    }
                }
            } else if let Some(rest) = self.beside_null_check(cur, holds) {
                self.apply_guard_refinements(rest, holds, env, guard_depth + 1);
            }
            if holds == (op == "==") {
                self.note_missing_authority(cur, env);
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
        if !holds {
            self.note_refused_uri(cur, env);
        }

        let args: Vec<Node<'a>> = cur
            .child_by_field_name("arguments")
            .map(|al| al.named_children(&mut al.walk()).collect())
            .unwrap_or_default();
        if let (true, "matches", Some(o)) = (holds, mname, obj) {
            env.mark_matched(self.text(o));
            if let Some((name, value)) = self.text(o).split_once(".matcher(") {
                let compiled = super::url_safety::compiled_patterns(self.source);
                if let Some(p) = compiled.get(name.trim()) {
                    env.mark_pattern_match(value.trim_end_matches(')'), p, true);
                }
            }
        }
        if let (false, "contains", Some(o), Some(&arg)) = (holds, mname, obj, args.first()) {
            if matches!(
                self.eval_expr(arg, env).as_const_str().as_deref(),
                Some(".." | "../")
            ) {
                env.mark_no_parent_steps(self.text(o));
            }
            if self.eval_expr(arg, env).as_const_str().as_deref() == Some("/")
                || self.text(arg) == "File.separator"
            {
                env.mark_no_separators(self.text(o));
            }
        }
        if let (true, Some(&arg)) = (holds, args.first()) {
            let arg_txt = self.text(arg);
            match (mname, obj) {
                ("equals" | "equalsIgnoreCase", Some(o)) => {
                    let fixed = |v| matches!(v, AbstractValue::ConstStr(s) if !s.is_empty());
                    if fixed(self.eval_expr(o, env)) {
                        env.mark_allowlisted(arg_txt);
                    } else if fixed(self.eval_expr(arg, env)) {
                        env.mark_allowlisted(self.text(o));
                    }
                }
                ("contains", Some(o)) if java_lists::builds_fixed_list(self.text(o)) => {
                    let items: Vec<Node<'a>> = o
                        .child_by_field_name("arguments")
                        .map(|al| al.named_children(&mut al.walk()).collect())
                        .unwrap_or_default();
                    if items.iter().all(|&item| {
                        self.is_checked_null(item, cur, arg_txt)
                            || matches!(self.eval_expr(item, env), AbstractValue::ConstStr(s) if !s.is_empty())
                    }) {
                        env.mark_allowlisted(arg_txt);
                    }
                }
                ("startsWith", Some(o)) => {
                    let prefix = self.eval_expr(arg, env);
                    env.mark_url_prefix(self.text(o), &prefix);
                }
                ("contains", Some(o)) => self.note_listed(o, arg, env),
                ("matches", Some(o)) => {
                    let (pattern, value) = match args.get(1) {
                        Some(&v) if self.text(o).ends_with("Pattern") => (arg, v),
                        _ => (arg, o),
                    };
                    if let AbstractValue::ConstStr(p) = self.eval_expr(pattern, env) {
                        env.mark_pattern_match(self.text(value), &p, true);
                    }
                }
                _ if super::url_safety::is_inside_check(mname) => {
                    for arg in &args {
                        env.mark_local_path(self.text(*arg));
                    }
                }
                _ if super::url_safety::is_validator_name(mname) => {
                    env.mark_validated_url(arg_txt);
                }
                _ => {}
            }
        }

        if let (true, "equals", Some(o), Some(&arg)) = (holds, mname, obj, args.first()) {
            self.note_checked_parent(o, arg, env);
        }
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
                let arg_class = self.resolve_receiver_class(arg, env);
                if recv_is_path && matches!(arg_class.as_deref(), Some("Path" | "var")) {
                    // A folder the server chose (only its value is not known here), or one that
                    // passed a check of its own.
                    if (arg_val == AbstractValue::Unknown && self.is_set_by_server(arg, 0))
                        || matches!(&arg_val, AbstractValue::Sanitized(m) if m & CWE_MASK_PATH != 0)
                    {
                        return true;
                    }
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
                self.note_folder_of_caller(o, arg_node, recv_is_path, env);
                return;
            }
            if let Some(root_var) = self.root_identifier(o) {
                let is_canonicalized = self.is_canonical_path_expr(o, env)
                    || (o.kind() == "identifier"
                        && (env.normalized_vars.contains(root_var)
                            || env.has_no_parent_step(root_var)));
                if is_canonicalized {
                    self.sanitize_var_for(root_var, java_paths::INSIDE, env);
                    self.mark_inside(o, true, env);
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
                    env.fixed_programs.remove(aname);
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
            "toAbsolutePath" | "toString" | "toPath" | "toFile" => {
                self.is_canonical_path_expr(obj, env)
            }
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

    fn sanitize_var_for(&self, var: &str, mask: u32, env: &mut Env) {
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
    super::url_safety::concat_origin(left, right, left.join(right))
}

fn checked_int32_fold(a: i64, b: i64, op: fn(i32, i32) -> Option<i32>) -> AbstractValue {
    match (i32::try_from(a), i32::try_from(b)) {
        (Ok(x), Ok(y)) => op(x, y)
            .map(|r| AbstractValue::ConstInt(i64::from(r)))
            .unwrap_or(AbstractValue::Clean),
        _ => AbstractValue::Clean,
    }
}

/// A number or boolean holds no text an attacker could shape into code.
fn is_numeric_type(ty: &str) -> bool {
    matches!(
        ty.trim().strip_prefix("java.lang.").unwrap_or(ty.trim()),
        "int"
            | "long"
            | "short"
            | "byte"
            | "double"
            | "float"
            | "boolean"
            | "Integer"
            | "Long"
            | "Short"
            | "Byte"
            | "Double"
            | "Float"
            | "Boolean"
    )
}

/// `SecureDocumentBuilderFactory.newInstance()` and its siblings return hardened factories.
fn is_secure_xml_factory(expr: &str) -> bool {
    let class = expr.trim().split(['.', '(']).next().unwrap_or("");
    class.starts_with("Secure") && class.ends_with("Factory") && expr.contains(".new")
}

#[cfg(test)]
mod tests;
