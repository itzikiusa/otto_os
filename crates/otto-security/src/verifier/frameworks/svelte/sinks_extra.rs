//! Round 2 Svelte / SvelteKit ecosystem sinks: Bun & Deno runtime adapters, OG image renderers,
//! Auth0 / Firebase / Appwrite, KaTeX / Mermaid / Lexical / Milkdown / remark-html / rehype-raw,
//! realtime/RPC clients (Apollo, Socket.IO, PartyKit, Convex, ElectricSQL), server datastores
//! (better-sqlite3, pg, ioredis), email renderers (svelte-email, Resend), and UploadThing.

use super::super::super::eval::{
    CWE_MASK_CMDI, CWE_MASK_PATH, CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XSS,
};
use super::super::{FrameworkSinkHit, SinkArgScope};
use super::sinks::is_fixed_host_or_relative_url_expr;
use super::{arg_text, is_tagged_template, SvelteCallee};

const MASK_NONE: u16 = 0;

fn hit(
    cwe: &'static str,
    mask: u16,
    rule_id: &'static str,
    message: &'static str,
    scope: SinkArgScope,
) -> FrameworkSinkHit {
    FrameworkSinkHit {
        cwe,
        mask,
        rule_id,
        message,
        scope,
    }
}

/// Dispatches Round 2 Svelte ecosystem sinks.
pub(super) fn match_extra_svelte_sink(
    c: &SvelteCallee,
    m: &str,
    raw: &str,
) -> Option<FrameworkSinkHit> {
    adapter_runtime_sink(c, m)
        .or_else(|| auth_and_cloud_sink(c, m, raw))
        .or_else(|| rich_content_and_email_sink(c, m, raw))
        .or_else(|| realtime_rpc_and_db_sink(c, m, raw))
}

/// `svelte-adapter-bun` (`Bun.spawn`/`spawnSync`, `Bun.file`/`write`) and
/// `svelte-adapter-deno` (`Deno.Command`, `Deno.readTextFile`/`open`/`writeFile`).
fn adapter_runtime_sink(c: &SvelteCallee, m: &str) -> Option<FrameworkSinkHit> {
    let recv = c.recv();
    if recv == "Bun" && matches!(m, "spawn" | "spawnSync") {
        return Some(hit(
            "CWE-78",
            CWE_MASK_CMDI,
            "otto.verifier.svelte.bun-spawn-cmdi",
            "Tainted command reaches Bun.spawn/spawnSync in SvelteKit Bun adapter.",
            SinkArgScope::Index(0),
        ));
    }
    if recv == "Deno" && m == "Command" {
        return Some(hit(
            "CWE-78",
            CWE_MASK_CMDI,
            "otto.verifier.svelte.deno-command-cmdi",
            "Tainted command reaches Deno.Command in SvelteKit Deno adapter.",
            SinkArgScope::Index(0),
        ));
    }
    if (recv == "Bun" && matches!(m, "file" | "write"))
        || (recv == "Deno"
            && matches!(
                m,
                "readTextFile"
                    | "readFile"
                    | "writeTextFile"
                    | "writeFile"
                    | "open"
                    | "remove"
                    | "stat"
            ))
    {
        return Some(hit(
            "CWE-22",
            CWE_MASK_PATH,
            "otto.verifier.svelte.adapter-fs-path-traversal",
            "Tainted file path reaches Bun/Deno adapter filesystem API.",
            SinkArgScope::Index(0),
        ));
    }
    None
}

/// `@auth0/auth0-spa-js`, `sveltefire` (`firebase`), `appwrite`, `iron-session`, `@uploadthing/svelte`.
fn auth_and_cloud_sink(c: &SvelteCallee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    let recv_lower = c.recv().to_ascii_lowercase();
    let lower_raw = raw.to_ascii_lowercase();

    // @auth0/auth0-spa-js `loginWithRedirect`, appwrite `createOAuth2Session`, firebase `signInWithRedirect`
    if m == "loginWithRedirect"
        && (raw.contains("targetUrl")
            || raw.contains("redirect_uri")
            || recv_lower.contains("auth0"))
    {
        return Some(hit(
            "CWE-601",
            CWE_MASK_REDIRECT,
            "otto.verifier.svelte.auth0-open-redirect",
            "Tainted redirect target reaches Auth0 loginWithRedirect.",
            SinkArgScope::All,
        ));
    }
    if m == "createOAuth2Session" && (recv_lower == "account" || c.lower.contains("appwrite")) {
        return Some(hit(
            "CWE-601",
            CWE_MASK_REDIRECT,
            "otto.verifier.svelte.appwrite-open-redirect",
            "Tainted success/failure URL reaches Appwrite createOAuth2Session.",
            SinkArgScope::All,
        ));
    }
    if m == "signInWithRedirect"
        && (c.bare() || recv_lower.contains("auth") || c.lower.contains("firebase"))
    {
        return Some(hit(
            "CWE-601",
            CWE_MASK_REDIRECT,
            "otto.verifier.svelte.firebase-open-redirect",
            "Tainted provider/redirect reaches Firebase signInWithRedirect.",
            SinkArgScope::All,
        ));
    }

    // iron-session insecure cookie configuration
    if m == "getIronSession"
        && (lower_raw.contains("httponly: false")
            || lower_raw.contains("httponly:false")
            || lower_raw.contains("secure: false")
            || lower_raw.contains("secure:false"))
    {
        return Some(hit(
            "CWE-614",
            MASK_NONE,
            "otto.verifier.svelte.iron-session-insecure-cookie",
            "iron-session cookieOptions explicitly disables httpOnly or secure flag.",
            SinkArgScope::Unconditional,
        ));
    }

    // Storage path traversal: firebase `ref(storage, path)`, appwrite `getFileDownload`,
    // `@uploadthing/svelte` `utapi.deleteFiles(key)` / `getFileUrls(key)`
    if (c.bare() && m == "ref" && lower_raw.contains("storage"))
        || (matches!(m, "getFileDownload" | "getFileView" | "deleteFile")
            && (recv_lower == "storage" || c.lower.contains("appwrite")))
        || (matches!(m, "deleteFiles" | "getFileUrls" | "renameFiles")
            && (recv_lower == "utapi" || c.lower.contains("uploadthing")))
    {
        let scope = if m == "ref" || m.starts_with("getFile") || m == "deleteFile" {
            SinkArgScope::Index(1)
        } else {
            SinkArgScope::Index(0)
        };
        return Some(hit(
            "CWE-22",
            CWE_MASK_PATH,
            "otto.verifier.svelte.cloud-storage-path",
            "Tainted storage key/path reaches Firebase/Appwrite/UploadThing storage API.",
            scope,
        ));
    }

    None
}

/// `sveltekit-og`, `katex`, `mermaid`, `svelte-lexical`, `milkdown`, `remark-html`, `rehype-raw`,
/// `svelte-email`, `resend`.
fn rich_content_and_email_sink(c: &SvelteCallee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    let recv_lower = c.recv().to_ascii_lowercase();
    let lower_raw = raw.to_ascii_lowercase();

    // sveltekit-og (`ImageResponse`, `htmlToSatori`)
    if matches!(m, "ImageResponse" | "htmlToSatori") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.og-html-injection",
            "Tainted HTML/markup reaches sveltekit-og ImageResponse/htmlToSatori.",
            SinkArgScope::Index(0),
        ));
    }

    // KaTeX `renderToString(tex, { trust: true })` (safe by default when `trust: true` is absent!)
    if matches!(m, "renderToString" | "render")
        && recv_lower == "katex"
        && (lower_raw.contains("trust: true") || lower_raw.contains("trust:true"))
    {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.katex-trust-xss",
            "KaTeX renderToString/render called with trust: true allows javascript: URI / HTML injection.",
            SinkArgScope::Index(0),
        ));
    }

    // Mermaid `mermaid.initialize({ securityLevel: 'loose' })` or `mermaid.render(id, def)`
    if recv_lower == "mermaid" {
        if m == "initialize" && lower_raw.contains("loose") {
            return Some(hit(
                "CWE-79",
                CWE_MASK_XSS,
                "otto.verifier.svelte.mermaid-loose-security",
                "Mermaid configured with securityLevel: 'loose' enables arbitrary HTML/script execution.",
                SinkArgScope::Unconditional,
            ));
        }
        if m == "render" {
            return Some(hit(
                "CWE-79",
                CWE_MASK_XSS,
                "otto.verifier.svelte.mermaid-render-xss",
                "Tainted diagram definition passed to mermaid.render().",
                SinkArgScope::Index(1),
            ));
        }
    }

    // svelte-lexical `$generateNodesFromDOM` / `$generateHtmlFromNodes`
    if c.bare() && matches!(m, "$generateNodesFromDOM" | "$generateHtmlFromNodes") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.lexical-html-xss",
            "Tainted DOM/HTML passed to Lexical HTML node generator.",
            SinkArgScope::All,
        ));
    }

    // Milkdown `replaceAll(md)` / `insert(md)` on milkdown/crepe editor receiver
    if matches!(m, "replaceAll" | "insert")
        && matches!(recv_lower.as_str(), "milkdown" | "crepe" | "milkdownutils")
    {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.milkdown-xss",
            "Tainted markdown injected into Milkdown editor.",
            SinkArgScope::Index(0),
        ));
    }

    // remark-html (`remarkHtml({ sanitize: false })`) & rehype-raw (`use(rehypeRaw)`)
    if m == "remarkHtml"
        && (lower_raw.contains("sanitize: false") || lower_raw.contains("sanitize:false"))
    {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.remark-html-unsanitized",
            "remark-html explicitly disables sanitization (`sanitize: false`).",
            SinkArgScope::Unconditional,
        ));
    }
    if m == "use" && raw.contains("rehypeRaw") && !raw.contains("rehypeSanitize") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.rehype-raw-unsanitized",
            "rehype-raw enables raw HTML parsing without rehype-sanitize.",
            SinkArgScope::Unconditional,
        ));
    }

    // svelte-email (`svelteEmail.render`) & resend (`resend.emails.send({ html })`)
    if m == "render" && matches!(recv_lower.as_str(), "svelteemail" | "emailrenderer") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.email-template-xss",
            "Tainted props/HTML rendered via svelte-email.",
            SinkArgScope::Index(0),
        ));
    }
    if m == "send"
        && (c.lower.contains("resend.emails") || recv_lower == "emails")
        && lower_raw.contains("html")
    {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.resend-html-injection",
            "Tainted HTML passed to Resend emails.send({ html }).",
            SinkArgScope::Index(0),
        ));
    }

    None
}

/// Realtime/RPC clients (`@apollo/client`, `socket.io-client`, `partysocket`, `convex-svelte`,
/// `electric-sql`) and server datastores (`better-sqlite3`, `pg`, `ioredis`).
fn realtime_rpc_and_db_sink(c: &SvelteCallee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    let recv_lower = c.recv().to_ascii_lowercase();
    let arg0 = arg_text(raw, 0).unwrap_or_default();

    // Realtime & RPC client SSRF (with fixed-host / relative-path exemption)
    if matches!(
        m,
        "ApolloClient" | "PartySocket" | "ConvexHttpClient" | "ShapeStream"
    ) || (c.bare() && m == "io")
    {
        if is_fixed_host_or_relative_url_expr(&arg0) {
            return None;
        }
        return Some(hit(
            "CWE-918",
            MASK_NONE,
            "otto.verifier.svelte.realtime-client-ssrf",
            "Tainted endpoint URL passed to Apollo/Socket.IO/PartySocket/Convex/ElectricSQL client.",
            SinkArgScope::Index(0),
        ));
    }

    // better-sqlite3 (`sqlite.prepare(sql)` / `sqlite.exec(sql)`) & pg (`pgPool.query` / `pgClient.query`)
    if !is_tagged_template(&arg0) {
        if matches!(m, "prepare" | "exec")
            && matches!(recv_lower.as_str(), "sqlite" | "sqlite3" | "bettersqlite")
        {
            return Some(hit(
                "CWE-89",
                CWE_MASK_SQLI,
                "otto.verifier.svelte.sqlite-sql-injection",
                "Tainted SQL string passed to better-sqlite3 prepare/exec.",
                SinkArgScope::Index(0),
            ));
        }
        if m == "query" && matches!(recv_lower.as_str(), "pgpool" | "pgclient" | "pg") {
            return Some(hit(
                "CWE-89",
                CWE_MASK_SQLI,
                "otto.verifier.svelte.pg-sql-injection",
                "Tainted SQL template passed to node-postgres (pg) query().",
                SinkArgScope::Index(0),
            ));
        }
    }

    // ioredis (`redis.eval(lua, ...)` / `redis.evalsha` / `redis.sendCommand`)
    if matches!(m, "eval" | "sendCommand" | "call")
        && matches!(recv_lower.as_str(), "redis" | "ioredis" | "redisclient")
    {
        return Some(hit(
            "CWE-943",
            MASK_NONE,
            "otto.verifier.svelte.redis-lua-injection",
            "Tainted Lua script or raw command passed to ioredis.",
            SinkArgScope::Index(0),
        ));
    }

    None
}
