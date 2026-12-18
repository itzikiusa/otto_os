//! Svelte & SvelteKit ecosystem security catalog for Otto's Stage-2 static verifier.
//!
//! Covers Svelte 4/5 core, SvelteKit server/client load & actions, official runtime adapters,
//! routers, form/validation libraries, authentication/session adapters, markdown/rich-text/HTML
//! sanitizers, UI component libraries, GraphQL/RPC/data-fetching clients, and SvelteKit server
//! database/ORM integrations.
//!
//! Soundness contract:
//! - Pure deterministic Rust: zero regex, zero I/O, zero network, zero AI.
//! - Unknown or unmodeled APIs return `None` / `false` (never a clean verdict).
//! - Sanitizers are strictly CWE-typed and require known library receivers or verified imports:
//!   an HTML sanitizer sets only `CWE_MASK_XSS` and never refutes SQLi, CMDi, Path, or SSRF.
//! - Parameterized SQL/ORM APIs check only the SQL template argument (never bound parameters)
//!   and exempt tagged templates (`sql\`...\``).
//! - Fixed-host and relative-path `fetch()` calls (`fetch('/api/items/' + id)`) are never SSRF.
//! - Safe JSON/text responders (`json()`, `text()`, `fail()`, `message()`) are never XSS sinks.

#![allow(dead_code)]

pub(crate) mod sanitizers;
pub(crate) mod sinks;
pub(crate) mod sinks_extra;
pub(crate) mod sources;

#[cfg(test)]
mod tests;

use std::collections::HashSet;

use super::super::eval::AbstractValue;

pub(crate) use sanitizers::{is_svelte_safe_call, svelte_sanitizer_mask};
#[allow(unused_imports)]
pub(crate) use sinks::{
    match_svelte_assignment_sink, match_svelte_sink, match_svelte_template_attr_sink,
    match_svelte_template_sink,
};
pub(crate) use sources::{
    is_svelte_source_call, is_svelte_source_member, is_svelte_source_param,
    svelte_source_destructured_bindings,
};

/// Every Svelte / SvelteKit ecosystem framework or library genuinely modeled in this module.
/// Every entry backs active source, sink, safe-exemption, or CWE-typed sanitizer logic.
pub(crate) const CATALOG_FRAMEWORKS: &[&str] = &[
    // Core & runtime SvelteKit adapters (9)
    "svelte",
    "@sveltejs/kit",
    "@sveltejs/adapter-node",
    "@sveltejs/adapter-cloudflare",
    "@sveltejs/adapter-vercel",
    "@sveltejs/adapter-netlify",
    "svelte-adapter-bun",
    "svelte-adapter-deno",
    "sveltekit-adapter-aws",
    "@sveltejs/enhanced-img",
    "sveltekit-og",
    // Routers & URL/navigation utilities (8)
    "svelte-routing",
    "svelte-spa-router",
    "@roxi/routify",
    "tinro",
    "svelte-navigator",
    "@mateothegreat/svelte5-router",
    "sv-router",
    "sveltekit-search-params",
    // Forms & schema validation (10)
    "sveltekit-superforms",
    "formsnap",
    "felte",
    "svelte-forms-lib",
    "svelte-forms",
    "svelte-use-form",
    "zod",
    "valibot",
    "yup",
    "arktype",
    // Authentication, sessions & crypto (14)
    "@auth/sveltekit",
    "lucia",
    "better-auth",
    "@clerk/sveltekit",
    "@supabase/ssr",
    "svelte-kit-sessions",
    "@kinde-oss/kinde-auth-sveltekit",
    "oslo",
    "arctic",
    "@auth0/auth0-spa-js",
    "sveltefire",
    "appwrite",
    "svelte-turnstile",
    "iron-session",
    // Markdown, rich-text, math, diagrams & HTML sanitizers (23)
    "mdsvex",
    "svelte-markdown",
    "svelte-exmarkdown",
    "carta-md",
    "marked",
    "markdown-it",
    "showdown",
    "katex",
    "mermaid",
    "svelte-lexical",
    "milkdown",
    "remark-html",
    "rehype-raw",
    "dompurify",
    "isomorphic-dompurify",
    "sanitize-html",
    "xss",
    "xss-filters",
    "rehype-sanitize",
    "escape-html",
    "he",
    "shiki",
    "highlight.js",
    "sanitize-filename",
    // UI component libraries & rich editors (9)
    "bits-ui",
    "shadcn-svelte",
    "@skeletonlabs/skeleton",
    "flowbite-svelte",
    "svelte-ux",
    "@melt-ui/svelte",
    "svelte-tiptap",
    "svelte-quill",
    "svelte-sonner",
    // Data fetching, GraphQL, RPC, realtime, email & streaming (17)
    "@tanstack/svelte-query",
    "trpc-sveltekit",
    "houdini",
    "@urql/svelte",
    "svelte-apollo",
    "@apollo/client",
    "socket.io-client",
    "partysocket",
    "convex-svelte",
    "electric-sql",
    "telefunc",
    "devalue",
    "sveltekit-rate-limiter",
    "sveltekit-flash-message",
    "sveltekit-sse",
    "svelte-email",
    "resend",
    // SvelteKit server database, ORM, storage & i18n integrations (18)
    "drizzle-orm",
    "@prisma/client",
    "@libsql/client",
    "@neondatabase/serverless",
    "@vercel/postgres",
    "kysely",
    "better-sqlite3",
    "pg",
    "ioredis",
    "pocketbase",
    "@uploadthing/svelte",
    "svelte-i18n",
    "sveltekit-i18n",
    "typesafe-i18n",
    "@portabletext/svelte",
    "remult",
    "@inlang/paraglide-js",
    "svelte-persisted-store",
];

/// Fast conservative prefilter: returns true if `src` contains any Svelte/SvelteKit sink token.
pub(crate) fn might_contain_svelte_sink(src: &str) -> bool {
    const TOKENS: &[&str] = &[
        "{@html",
        "<svelte:element",
        "srcdoc=",
        "srcdoc={",
        "href={",
        "formaction=",
        "formaction={",
        "redirect(",
        "goto(",
        "$goto(",
        "$redirect(",
        "navigate(",
        "push(",
        "replace(",
        "setHeaders(",
        "headers.set(",
        "cookies.set(",
        "transformPageChunk",
        "text/html",
        "dangerouslyPasteHTML",
        "setContent(",
        "renderSSR(",
        ".render(",
        "makeHtml(",
        "marked.parse(",
        "parseInline(",
        "marked(",
        "renderInline(",
        "md.render(",
        "mdsvex.compile(",
        "reporterDom(",
        "devalue.uneval(",
        "uneval(",
        "toastStore.trigger(",
        "modalStore.trigger(",
        "signIn(",
        "signInWithOAuth(",
        "redirectToSignIn(",
        "redirectToSignUp(",
        "createAuthorizationURL(",
        "sql.raw(",
        "$queryRawUnsafe(",
        "$executeRawUnsafe(",
        "exec(",
        "prepare(",
        "query(",
        "execute(",
        ".or(",
        ".filter(",
        "getList(",
        "getFullList(",
        "getFirstListItem(",
        "gql(",
        "download(",
        "upload(",
        "createSignedUrl(",
        "BUCKET.",
        "R2.",
        "blobStore.",
        "kit.read(",
        "server.read(",
        "fetch(",
        "createClient(",
        "createTRPCClient(",
        "telefunc(",
        "emit(",
        "innerHTML",
        "outerHTML",
        "document.cookie",
        "location.href",
        "window.location",
        "location.assign",
        "location.replace",
        "createHash(",
        "sha1(",
        "md5(",
        "SvelteMarkdown",
        "<enhanced:img",
        "Bun.spawn",
        "Bun.file(",
        "Bun.write(",
        "Deno.Command",
        "Deno.read",
        "Deno.write",
        "Deno.open(",
        "Deno.remove(",
        "Deno.stat(",
        "loginWithRedirect(",
        "createOAuth2Session(",
        "signInWithRedirect(",
        "getIronSession(",
        "ref(",
        "getFileDownload(",
        "getFileView(",
        "deleteFile(",
        "deleteFiles(",
        "getFileUrls(",
        "renameFiles(",
        "ImageResponse(",
        "htmlToSatori(",
        "katex.render",
        "mermaid.render(",
        "mermaid.initialize(",
        "$generateNodesFromDOM(",
        "$generateHtmlFromNodes(",
        "replaceAll(",
        ".insert(",
        "remarkHtml(",
        "rehypeRaw",
        "emails.send(",
        "ApolloClient(",
        "PartySocket(",
        "ConvexHttpClient(",
        "ShapeStream(",
        "io(",
        ".eval(",
        "sendCommand(",
        ".call(",
    ];
    static AC: std::sync::OnceLock<aho_corasick::AhoCorasick> = std::sync::OnceLock::new();
    AC.get_or_init(|| super::build_ac(TOKENS)).is_match(src)
}

/// Normalized dotted callee helper shared across Svelte submodules.
pub(crate) struct SvelteCallee {
    pub(crate) segs: Vec<String>,
    pub(crate) bases: Vec<String>,
    pub(crate) lower: String,
}

impl SvelteCallee {
    pub(crate) fn parse(txt: &str) -> Self {
        let mut s = squash_ws(txt).replace("?.", ".").replace("!.", ".");
        if let Some(stripped) = s.strip_prefix("this.") {
            s = stripped.to_owned();
        }
        let segs = split_top_level(&s, '.');
        let bases = segs.iter().map(|g| seg_base(g).to_owned()).collect();
        Self {
            segs,
            bases,
            lower: s.to_ascii_lowercase(),
        }
    }

    pub(crate) fn bare(&self) -> bool {
        self.bases.len() == 1
    }

    pub(crate) fn root(&self) -> &str {
        self.bases.first().map_or("", String::as_str)
    }

    pub(crate) fn method(&self) -> &str {
        self.bases.last().map_or("", String::as_str)
    }

    pub(crate) fn recv(&self) -> &str {
        match self.bases.len() {
            0 | 1 => "",
            n => self.bases[n - 2].as_str(),
        }
    }

    pub(crate) fn path(&self) -> String {
        self.bases.join(".")
    }
}

pub(crate) fn squash_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut pending_ws = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            pending_ws = true;
            continue;
        }
        if pending_ws && is_ident_char(ch) && out.chars().last().is_some_and(is_ident_char) {
            out.push(' ');
        }
        pending_ws = false;
        out.push(ch);
    }
    out
}

fn is_ident_char(c: char) -> bool {
    c.is_alphanumeric() || c == '_' || c == '$'
}

pub(crate) fn split_top_level(s: &str, sep: char) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for ch in s.chars() {
        if let Some(q) = quote {
            cur.push(ch);
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == q {
                quote = None;
            }
            continue;
        }
        match ch {
            '\'' | '"' | '`' => {
                quote = Some(ch);
                cur.push(ch);
            }
            '(' | '[' | '{' => {
                depth += 1;
                cur.push(ch);
            }
            ')' | ']' | '}' => {
                depth = (depth - 1).max(0);
                cur.push(ch);
            }
            c if c == sep && depth == 0 => {
                out.push(std::mem::take(&mut cur));
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

pub(crate) fn seg_base(seg: &str) -> &str {
    let s = seg.trim();
    let end = s.find(['(', '[', '<']).unwrap_or(s.len());
    s[..end].trim()
}

pub(crate) fn call_args_inner(raw: &str) -> Option<&str> {
    let bytes = raw.as_bytes();
    let mut depth = 0i32;
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    let mut last_close = None;
    for (i, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
            continue;
        }
        match b {
            b'\'' | b'"' | b'`' => quote = Some(b),
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    last_close = Some(i);
                }
            }
            _ => {}
        }
    }
    let close = last_close?;
    let mut d = 0i32;
    let mut q: Option<u8> = None;
    let mut idx = close;
    while idx > 0 {
        idx -= 1;
        let b = bytes[idx];
        if let Some(qc) = q {
            if b == qc {
                let mut bs = 0usize;
                let mut k = idx;
                while k > 0 && bytes[k - 1] == b'\\' {
                    bs += 1;
                    k -= 1;
                }
                if bs.is_multiple_of(2) {
                    q = None;
                }
            }
            continue;
        }
        match b {
            b'\'' | b'"' | b'`' => q = Some(b),
            b')' => d += 1,
            b'(' => {
                if d == 0 {
                    return Some(&raw[idx + 1..close]);
                }
                d -= 1;
            }
            _ => {}
        }
    }
    None
}

pub(crate) fn arg_text(raw: &str, idx: usize) -> Option<String> {
    let inner = call_args_inner(raw)?;
    let parts = split_top_level(inner, ',');
    parts.get(idx).map(|s| s.trim().to_owned())
}

pub(crate) fn has_import(imports: &HashSet<String>, pkgs: &[&str]) -> bool {
    imports.iter().any(|imp| {
        let lower = imp.to_ascii_lowercase();
        pkgs.iter()
            .any(|p| lower == *p || lower.starts_with(&format!("{p}/")))
    })
}

pub(crate) fn is_tagged_template(arg: &str) -> bool {
    let t = arg.trim();
    if let Some(bt) = t.find('`') {
        bt > 0 && t.ends_with('`')
    } else {
        false
    }
}

pub(crate) fn const_str(v: Option<&AbstractValue>) -> Option<&str> {
    match v {
        Some(AbstractValue::ConstStr(s)) => Some(s.as_str()),
        _ => None,
    }
}
