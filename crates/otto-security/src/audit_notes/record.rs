//! The record of single rules on real Go and JavaScript projects.
//!
//! Reading a sample of alerts on open-source projects showed that some rules are mostly right and
//! others mostly wrong, whatever the project. For Go, a rule of another engine is shown by default
//! when about six in ten of its judged alerts were useful. The same limit did not help for
//! JavaScript, so there only the rules that were mostly wrong step back. Nothing is dropped: the
//! alert stays in the report as low confidence, and returns to the normal list when another engine
//! reports the same line with a rule that is shown (see `consensus`).

use super::demote;
use crate::{Finding, FindingRelevance};

const WEAK_RECORD: &str =
    "On real projects this rule is wrong more often than right. No other check confirmed this line.";
const NO_RECORD: &str =
    "This rule has not been checked on enough real projects to show it by default. No other check confirmed this line.";

/// Rules of other engines with a good record in Go.
const GOOD_GO: &[&str] = &[
    "G108",
    "G114",
    "G301",
    "G302",
    "G306",
    "G402",
    "G703",
    "G704",
    "avoid-bind-to-all-interfaces",
    "avoid-ssh-insecure-ignore-host-key",
    "bypass-tls-verification",
    "cookie-missing-httponly",
    "dangerous-exec-command",
    "string-to-int-signedness-cast",
    "use-of-md5",
    "use-of-sha1",
    "use-tls",
];
const WEAK_GO: &[&str] = &[
    "no-direct-write-to-responsewriter",
    "no-fprintf-to-responsewriter",
];
/// JS/TS rules that are noisy pattern-only guesses without dataflow context.
/// Note: `eval-detected`, `express-res-sendfile`, and `jwt-unverified-decode` are filtered
/// surgically by `audit_notes/js.rs` instead of blanket-demoted here so real tainted/unverified
/// usages stay visible.
const WEAK_JS: &[&str] = &["active-url"];
/// Weaknesses that give an attacker code, data, files, auth bypass, or broken crypto/TLS.
/// A Go rule for one of these is hidden only for a proven weak record, never for `NO_RECORD`.
const SERIOUS: &[&str] = &[
    "CWE-22", "CWE-77", "CWE-78", "CWE-79", "CWE-89", "CWE-90", "CWE-94", "CWE-95", "CWE-117",
    "CWE-134", "CWE-295", "CWE-297", "CWE-321", "CWE-326", "CWE-327", "CWE-328", "CWE-330",
    "CWE-338", "CWE-347", "CWE-352", "CWE-502", "CWE-601", "CWE-611", "CWE-614", "CWE-643",
    "CWE-798", "CWE-918", "CWE-942", "CWE-943", "CWE-1004", "CWE-1333", "CWE-1336",
];

/// Moves alerts of rules without a good record to low confidence.
pub(crate) fn mark(findings: &mut [Finding]) {
    for f in findings {
        if f.relevance == Some(FindingRelevance::LowConfidence) {
            continue;
        }
        if let Some(reason) = reason(f) {
            demote(f, reason);
        }
    }
}

fn reason(f: &Finding) -> Option<&'static str> {
    // Otto's own Stage-2 verifier proves dataflow/configuration directly and is never
    // blanket-demoted by external-engine track records.
    if !matches!(f.engine.as_str(), "opengrep" | "gosec") {
        return None;
    }
    let rule = f.rule.rsplit('.').next().unwrap_or(&f.rule);
    match f.path.rsplit('.').next()? {
        "go" if WEAK_GO.contains(&rule) => Some(WEAK_RECORD),
        "go" if GOOD_GO.contains(&rule) => None,
        "go" => {
            let serious = f.cwe_ids.iter().any(|c| SERIOUS.contains(&c.as_str()));
            (!serious).then_some(NO_RECORD)
        }
        "js" | "jsx" | "mjs" | "cjs" | "ts" | "tsx" | "mts" | "cts" | "vue" | "svelte" => {
            WEAK_JS.contains(&rule).then_some(WEAK_RECORD)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Check, Severity};

    fn finding(engine: &str, path: &str, rule: &str, cwe: &str) -> Finding {
        Finding {
            fingerprint: format!("{engine}-{path}-{rule}"),
            engine: engine.into(),
            check: Check::Sast,
            severity: Severity::High,
            root: "/repo".into(),
            path: path.into(),
            line: Some(3),
            end_line: Some(3),
            sarif_source: None,
            rule: rule.into(),
            title: "t".into(),
            description: "d".into(),
            fix: String::new(),
            cve_ids: Vec::new(),
            cwe_ids: vec![cwe.into()],
            package_name: None,
            installed_version: None,
            fixed_version: None,
            references: Vec::new(),
            original_severity: None,
            relevance: None,
            mitigation_reason: None,
            reachability: None,
            suppressions: Vec::new(),
        }
    }

    fn note(engine: &str, path: &str, rule: &str, cwe: &str) -> Option<String> {
        let mut found = [finding(engine, path, rule, cwe)];
        mark(&mut found);
        let low = found[0].relevance == Some(FindingRelevance::LowConfidence);
        assert_eq!(low, found[0].mitigation_reason.is_some());
        found[0].mitigation_reason.clone()
    }

    #[test]
    fn go_rules_need_a_good_record() {
        let run = |engine: &str, rule: &str, cwe: &str| note(engine, "a/b.go", rule, cwe);
        assert_eq!(run("gosec", "G402", "CWE-295"), None);
        let md5 = "go.lang.security.audit.crypto.use_of_weak_crypto.use-of-md5";
        assert_eq!(run("opengrep", md5, "CWE-328"), None);
        assert_eq!(
            run(
                "opengrep",
                "go.x.no-direct-write-to-responsewriter",
                "CWE-79"
            )
            .as_deref(),
            Some(WEAK_RECORD)
        );
        assert_eq!(
            run("opengrep", "go.x.some-new-rule", "CWE-200").as_deref(),
            Some(NO_RECORD)
        );
        // High-signal Go security CWEs (redirects, TLS, JWT, cookies, weak crypto, ReDoS) stay visible.
        for cwe in [
            "CWE-601", "CWE-295", "CWE-347", "CWE-614", "CWE-1333", "CWE-798",
        ] {
            assert_eq!(run("opengrep", "go.x.security-rule", cwe), None, "{cwe}");
        }
    }

    #[test]
    fn serious_go_weaknesses_and_ottos_own_checks_need_no_record() {
        assert_eq!(note("opengrep", "a.go", "go.x.new-sqli", "CWE-89"), None);
        assert_eq!(
            note("otto-verifier", "a.go", "otto.go.new", "CWE-200"),
            None
        );
        assert_eq!(
            note(
                "otto-verifier",
                "a.tsx",
                "otto.verifier.js.active-url",
                "CWE-79"
            ),
            None
        );
    }

    #[test]
    fn only_weak_rules_step_back_in_scripts_and_other_languages_are_left_alone() {
        let weak = note("opengrep", "a.tsx", "js.x.active-url", "CWE-79");
        assert_eq!(weak.as_deref(), Some(WEAK_RECORD));
        assert_eq!(
            note("opengrep", "a.ts", "js.x.eval-detected", "CWE-95"),
            None
        );
        assert_eq!(
            note("opengrep", "a.ts", "js.x.jwt-unverified-decode", "CWE-347"),
            None
        );
        assert_eq!(
            note("opengrep", "a.ts", "js.x.some-new-rule", "CWE-200"),
            None
        );
        assert_eq!(note("opengrep", "a.py", "py.eval-detected", "CWE-95"), None);
        assert_eq!(note("gitleaks", "a.go", "generic", "CWE-798"), None);
    }
}
