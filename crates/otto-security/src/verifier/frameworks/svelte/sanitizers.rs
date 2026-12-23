//! CWE-typed sanitizers and safe-call exemptions for the Svelte / SvelteKit ecosystem.
//!
//! Strict soundness rules:
//! - HTML sanitizers (`DOMPurify.sanitize`, `sanitizeHtml`, `filterXSS`, `rehypeSanitize`,
//!   `svelte/escape`, `escapeHtml`, `he.encode`) carry `CWE_MASK_XSS` ONLY — they NEVER sanitize
//!   SQLi, CMDi, Path Traversal, or SSRF.
//! - Bare sanitizer names require verified library imports; qualified calls require an explicit
//!   known sanitizer receiver (never blindly trusting `myObj.escapeHtml(x)`).
//! - `encodeURIComponent` carries `CWE_MASK_CRLF` ONLY (does not encode `'`, so not XSS-safe).
//! - Safe JSON/text response builders (`json()`, `text()`, `fail()`, `error()`, `message()`,
//!   `setError()`) and safe non-executing parsers (`devalue.parse`, `PortableText`, `Exmarkdown`)
//!   are explicitly exempted from false positives.

use std::collections::HashSet;

use super::super::super::eval::{
    CWE_MASK_ALL_INJECTION, CWE_MASK_CRLF, CWE_MASK_PATH, CWE_MASK_SQLI, CWE_MASK_XSS,
};
use super::{has_import, SvelteCallee};

/// Returns the CWE bitmask neutralized by a Svelte-ecosystem sanitizer call, or `None` if
/// the call is not a recognized CWE-typed sanitizer.
pub(crate) fn svelte_sanitizer_mask(
    func_txt: &str,
    mname: &str,
    imports: &HashSet<String>,
) -> Option<u32> {
    let c = SvelteCallee::parse(func_txt);
    let m = if mname.is_empty() { c.method() } else { mname };
    let recv_lower = c.recv().to_ascii_lowercase();

    // --- XSS-only HTML sanitizers & escapers (known receivers or verified imports ONLY) ---
    // DOMPurify / isomorphic-dompurify
    if m == "sanitize"
        && (matches!(
            recv_lower.as_str(),
            "dompurify" | "purify" | "isomorphicdompurify"
        ) || (c.bare() && has_import(imports, &["dompurify", "isomorphic-dompurify"])))
    {
        return Some(CWE_MASK_XSS);
    }

    // sanitize-html (`sanitizeHtml(...)`)
    if matches!(m, "sanitizeHtml" | "sanitizeHTML")
        && (matches!(recv_lower.as_str(), "sanitizehtml")
            || (c.bare() && has_import(imports, &["sanitize-html"])))
    {
        return Some(CWE_MASK_XSS);
    }

    // xss (`filterXSS(...)` / `xss(...)`)
    if (m == "filterXSS"
        && (matches!(recv_lower.as_str(), "xss") || (c.bare() && has_import(imports, &["xss"]))))
        || (c.bare() && m == "xss" && has_import(imports, &["xss"]))
    {
        return Some(CWE_MASK_XSS);
    }

    // rehype-sanitize (`rehypeSanitize(...)` in unified/remark/rehype pipelines)
    if matches!(m, "rehypeSanitize" | "rehype_sanitize")
        && (matches!(recv_lower.as_str(), "rehypesanitize" | "rehype")
            || (c.bare() && has_import(imports, &["rehype-sanitize"])))
    {
        return Some(CWE_MASK_XSS);
    }

    // svelte/escape, escape-html, he (`escape`, `escapeHtml`, `he.encode`)
    if c.bare()
        && m == "escape"
        && has_import(
            imports,
            &["svelte/escape", "svelte/internal", "escape-html", "he"],
        )
    {
        return Some(CWE_MASK_XSS);
    }
    if matches!(m, "encode" | "escape") && recv_lower == "he" {
        return Some(CWE_MASK_XSS);
    }
    if matches!(m, "escapeHtml" | "escapeHTML")
        && (matches!(
            recv_lower.as_str(),
            "escapehtml" | "he" | "entities" | "htmlentities" | "escapegoat" | "lodash" | "_"
        ) || (c.bare()
            && has_import(
                imports,
                &["escape-html", "he", "lodash", "lodash-es", "escape-goat"],
            )))
    {
        return Some(CWE_MASK_XSS);
    }

    // shiki & highlight.js syntax highlighters (escape HTML entities in rendered code blocks)
    if m == "codeToHtml"
        && (matches!(recv_lower.as_str(), "shiki" | "highlighter")
            || (c.bare() && has_import(imports, &["shiki"])))
    {
        return Some(CWE_MASK_XSS);
    }
    if matches!(m, "highlight" | "highlightAuto")
        && (matches!(recv_lower.as_str(), "hljs" | "highlightjs")
            || (c.bare() && has_import(imports, &["highlight.js"])))
    {
        return Some(CWE_MASK_XSS);
    }

    // xss-filters (`xssFilters.inHTMLData` / `inDoubleQuotedAttr` / `inSingleQuotedAttr`)
    if matches!(
        m,
        "inHTMLData" | "inDoubleQuotedAttr" | "inSingleQuotedAttr" | "inUnQuotedAttr"
    ) && (recv_lower == "xssfilters" || (c.bare() && has_import(imports, &["xss-filters"])))
    {
        return Some(CWE_MASK_XSS);
    }

    // sanitize-filename (`sanitizeFilename` strips `..`, `/`, `\`, NUL — unlike `path.basename`)
    if matches!(m, "sanitizeFilename" | "sanitizeFileName")
        && (recv_lower == "sanitizefilename"
            || (c.bare() && has_import(imports, &["sanitize-filename"])))
    {
        return Some(CWE_MASK_PATH);
    }

    // --- Strict scalar coercion via Zod / Valibot / Yup / ArkType / JS primitives ---
    // Only numeric/boolean/bigint coercions produce injection-free scalars; `z.string()` /
    // `v.string()` / `yup.string()` MUST NOT be treated as sanitizers!
    if matches!(
        c.path().as_str(),
        "z.number.parse"
            | "z.coerce.number.parse"
            | "z.boolean.parse"
            | "z.coerce.boolean.parse"
            | "z.bigint.parse"
            | "v.toNumber"
            | "valibot.toNumber"
            | "v.toBoolean"
            | "valibot.toBoolean"
            | "yup.number.cast"
            | "yup.boolean.cast"
            | "ark.number.assert"
            | "type.keywords.number"
            | "Number"
            | "Boolean"
            | "parseInt"
            | "parseFloat"
    ) {
        return Some(CWE_MASK_ALL_INJECTION);
    }

    // --- SQL identifier escaping (`drizzle-orm`, `kysely`, `pg-format`) ---
    if m == "identifier" && matches!(recv_lower.as_str(), "sql" | "pgformat") {
        return Some(CWE_MASK_SQLI);
    }

    // --- CRLF-only header encoding (`encodeURIComponent`) ---
    if c.bare() && m == "encodeURIComponent" {
        return Some(CWE_MASK_CRLF);
    }

    None
}

/// Returns true when a Svelte / SvelteKit call is explicitly known to be a safe responder,
/// auto-escaping helper, or safe non-executing parser (so it should NEVER be falsely flagged).
pub(crate) fn is_svelte_safe_call(func_txt: &str, mname: &str) -> bool {
    let c = SvelteCallee::parse(func_txt);
    let m = if mname.is_empty() { c.method() } else { mname };
    let recv = c.recv();

    // @sveltejs/kit safe JSON / plain-text / structured error & action responses
    if c.bare() && matches!(m, "json" | "text" | "fail" | "error") {
        return true;
    }

    // sveltekit-superforms & formsnap safe JSON action results
    if c.bare() && matches!(m, "message" | "setError" | "actionResult" | "setMessage") {
        return true;
    }

    // devalue.parse (safe structured deserializer, does NOT invoke eval/Function)
    if recv == "devalue" && m == "parse" {
        return true;
    }

    // oslo safe password hashing (Argon2id / Scrypt — never weak hash CWE-328)
    if matches!(recv, "Argon2id" | "Scrypt" | "argon2" | "scrypt") && m == "hash" {
        return true;
    }

    // sveltekit-rate-limiter boolean check (never a taint source or sink)
    if matches!(recv, "limiter" | "rateLimiter") && m == "check" {
        return true;
    }

    // svelte-i18n / sveltekit-i18n / typesafe-i18n / @inlang/paraglide-js safe message lookups
    if (c.bare() && matches!(m, "$_" | "format"))
        || matches!(recv, "m" | "LL" | "$LL")
        || (recv == "t" && m == "get")
    {
        return true;
    }

    // svelte-turnstile CAPTCHA verification & convex-svelte typed RPC hooks
    if (recv == "turnstile" && m == "verify")
        || (c.bare() && matches!(m, "useQuery" | "useMutation" | "setupConvex"))
    {
        return true;
    }

    // svelte-sonner & flowbite-svelte plain-text toast notifications
    if recv == "toast" && matches!(m, "success" | "error" | "info" | "warning" | "message") {
        return true;
    }

    // @portabletext/svelte, svelte-exmarkdown (AST-based safe components), Remult typed repos
    if (c.bare() && matches!(m, "PortableText" | "Exmarkdown"))
        || (c.lower.contains("remult.repo")
            && matches!(m, "find" | "findFirst" | "findId" | "count"))
    {
        return true;
    }

    // Headless accessible UI builders: bits-ui, @melt-ui/svelte, shadcn-svelte, flowbite-svelte,
    // svelte-ux (pure component state/class builders, never HTML execution sinks)
    if c.bare()
        && matches!(
            m,
            "createDialog"
                | "createPopover"
                | "createDropdownMenu"
                | "createTabs"
                | "createSelect"
                | "createTooltip"
                | "createAccordion"
                | "createCombobox"
                | "cn"
        )
    {
        return true;
    }

    // Parameterized query builders (Drizzle, Kysely, Houdini typed GraphQL operations)
    if matches!(
        m,
        "selectFrom" | "insertInto" | "updateTable" | "deleteFrom" | "graphql"
    ) {
        return true;
    }

    false
}
