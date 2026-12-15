//! Declarative, zero-AI framework knowledge catalogs for Otto's Stage-2 static verifier.
//!
//! Each language module models 20+ widely used frameworks, ORMs, database drivers, template
//! engines, and HTTP clients (ordered from most popular to niche) with:
//! - Untrusted input sources (annotated parameters, request accessors, extractors)
//! - Security sinks (with exact CWE bitmask, checked argument subset, and safe/parameterized
//!   exemptions so safe APIs are never falsely flagged)
//! - CWE-typed sanitizers (an HTML escaper never refutes SQLi/CMDi/Path)
//! - Fast prefilter tokens for `might_contain_sink`
//!
//! Soundness contract:
//! - Every module is pure deterministic Rust with zero network, zero I/O, and zero AI.
//! - Unknown or unmodeled APIs return `None` (never `Clean`), preserving opt-in soundness.
//! - Parameterized database APIs check ONLY the SQL template argument (never bound values),
//!   and auto-escaping template/JSON response builders are explicitly exempted from XSS.

pub(crate) mod c_cpp;
pub(crate) mod csharp;
pub(crate) mod go;
pub(crate) mod java;
pub(crate) mod js_ts;
pub(crate) mod python;
pub(crate) mod rust;
pub(crate) mod zig;

use super::eval::AbstractValue;

/// Describes which evaluated arguments of a framework sink call must be checked for taint
/// (and recorded for exact-line Stage-2 refutation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SinkArgScope {
    /// Check only positional argument at `idx` (e.g. SQL query string at arg 0, ignoring bound params).
    Index(usize),
    /// Check all positional arguments (e.g. `ProcessBuilder`, `exec.Command`).
    All,
    /// Check positional arguments up to `max` (e.g. LDAP search base + filter = `FirstN(2)`).
    FirstN(usize),
    /// Check the last positional argument (e.g. Express `res.redirect(302, url)`).
    Last,
    /// Check the receiver expression (e.g. `Path.read_text()`, `url.openConnection()`).
    Receiver,
    /// Configuration/algorithm sink that fires unconditionally when matched (e.g. weak MD5/SHA-1,
    /// unsafe deserialization `enableDefaultTyping`), never refuted by dataflow checks.
    Unconditional,
}

/// A matched framework security sink with exact CWE metadata and argument checking scope.
#[derive(Debug, Clone, Copy)]
pub(crate) struct FrameworkSinkHit {
    pub(crate) cwe: &'static str,
    pub(crate) mask: u16,
    pub(crate) rule_id: &'static str,
    pub(crate) message: &'static str,
    pub(crate) scope: SinkArgScope,
}

impl FrameworkSinkHit {
    /// Extracts the slice/vec of argument values relevant to this sink.
    pub(crate) fn relevant_args(
        &self,
        recv: Option<&AbstractValue>,
        args: &[AbstractValue],
    ) -> Vec<AbstractValue> {
        match self.scope {
            SinkArgScope::Index(i) => args.get(i).cloned().into_iter().collect(),
            SinkArgScope::All => args.to_vec(),
            SinkArgScope::FirstN(n) => args.iter().take(n).cloned().collect(),
            SinkArgScope::Last => args.last().cloned().into_iter().collect(),
            SinkArgScope::Receiver => recv.cloned().into_iter().collect(),
            SinkArgScope::Unconditional => Vec::new(),
        }
    }
}

/// Helper: returns true if `haystack` contains any token in `needles`.
#[inline]
pub(crate) fn contains_any(haystack: &str, needles: &[&str]) -> bool {
    needles.iter().any(|n| haystack.contains(n))
}
