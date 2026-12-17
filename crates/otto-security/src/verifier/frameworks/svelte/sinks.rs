//! Svelte & SvelteKit security sinks: call sinks, template directives/attributes, and
//! DOM/header/cookie assignment sinks across the Svelte ecosystem.

use super::super::super::eval::{
    is_weak_hash_algorithm, AbstractValue, CWE_MASK_CODE, CWE_MASK_CRLF, CWE_MASK_PATH,
    CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XSS,
};
use super::super::{FrameworkSinkHit, SinkArgScope};
use super::{arg_text, const_str, is_tagged_template, SvelteCallee};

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

/// Matches security-sensitive calls across the Svelte / SvelteKit ecosystem.
pub(crate) fn match_svelte_sink(
    func_txt: &str,
    mname: &str,
    args: &[AbstractValue],
    raw_call: &str,
) -> Option<FrameworkSinkHit> {
    let c = SvelteCallee::parse(func_txt);
    let m = if mname.is_empty() { c.method() } else { mname };

    redirect_sink(&c, m, args, raw_call)
        .or_else(|| xss_and_ssr_sink(&c, m, raw_call))
        .or_else(|| sql_and_datastore_sink(&c, m, raw_call))
        .or_else(|| path_and_storage_sink(&c, m, raw_call))
        .or_else(|| ssrf_and_rpc_sink(&c, m, raw_call))
        .or_else(|| header_cookie_crypto_sink(&c, m, args, raw_call))
        .or_else(|| super::sinks_extra::match_extra_svelte_sink(&c, m, raw_call))
}

fn redirect_sink(
    c: &SvelteCallee,
    m: &str,
    args: &[AbstractValue],
    raw: &str,
) -> Option<FrameworkSinkHit> {
    // @sveltejs/kit `redirect(302, location)` and `sveltekit-flash-message` `redirect(302, loc, msg, cookies)`
    if m == "redirect" && (c.bare() || matches!(c.recv(), "kit" | "router" | "flash")) {
        let scope = if args.len() >= 2 && matches!(args.first(), Some(AbstractValue::ConstInt(_))) {
            SinkArgScope::Index(1)
        } else {
            SinkArgScope::Index(0)
        };
        return Some(hit(
            "CWE-601",
            CWE_MASK_REDIRECT,
            "otto.verifier.svelte.open-redirect",
            "Tainted URL reaches SvelteKit/router redirect.",
            scope,
        ));
    }

    // SvelteKit `$app/navigation` `goto(url)`, @roxi/routify `$goto`/`$redirect`,
    // svelte-routing / svelte-navigator / sv-router / svelte5-router `navigate(url)`,
    // tinro `router.goto(url)`, svelte-spa-router `router.push(url)` / `router.replace(url)`
    if matches!(m, "goto" | "$goto" | "$redirect" | "navigate") {
        return Some(hit(
            "CWE-601",
            CWE_MASK_REDIRECT,
            "otto.verifier.svelte.router-open-redirect",
            "Tainted URL reaches Svelte client-side navigation/redirect.",
            SinkArgScope::Index(0),
        ));
    }
    if matches!(m, "push" | "replace")
        && matches!(c.recv(), "router" | "spaRouter" | "history" | "location")
        && arg_text(raw, 0).is_some_and(|a| !a.starts_with('{'))
    {
        return Some(hit(
            "CWE-601",
            CWE_MASK_REDIRECT,
            "otto.verifier.svelte.router-open-redirect",
            "Tainted URL reaches Svelte SPA router navigation.",
            SinkArgScope::Index(0),
        ));
    }

    // Auth redirects: @auth/sveltekit `signIn`, better-auth `signIn.social`,
    // @clerk/sveltekit `redirectToSignIn`/`redirectToSignUp`, @supabase/ssr `signInWithOAuth`,
    // @kinde-oss/kinde-auth-sveltekit, arctic `createAuthorizationURL`
    if matches!(
        m,
        "signIn"
            | "social"
            | "signInWithOAuth"
            | "redirectToSignIn"
            | "redirectToSignUp"
            | "createAuthorizationURL"
    ) && (raw.contains("redirectTo")
        || raw.contains("callbackURL")
        || raw.contains("callbackUrl")
        || raw.contains("returnBackUrl")
        || raw.contains("post_login_redirect_url")
        || m == "createAuthorizationURL")
    {
        return Some(hit(
            "CWE-601",
            CWE_MASK_REDIRECT,
            "otto.verifier.svelte.auth-open-redirect",
            "Tainted redirect/callback URL reaches SvelteKit auth flow.",
            SinkArgScope::All,
        ));
    }

    None
}

fn xss_and_ssr_sink(c: &SvelteCallee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    let recv_lower = c.recv().to_ascii_lowercase();

    // mdsvex `mdsvex.compile(src)` (require explicit `mdsvex` receiver; never bare `compile`)
    if m == "compile" && recv_lower == "mdsvex" {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.mdsvex-xss",
            "Tainted markdown/Svelte source compiled via mdsvex.",
            SinkArgScope::Index(0),
        ));
    }

    // Markdown / rich-text compilers producing unsanitized HTML:
    // marked `marked`/`marked.parse`, markdown-it `md.render`/`renderInline`,
    // showdown `makeHtml`, carta-md `renderSSR`/`render` (unless sanitizer configured)
    if (c.bare() && m == "marked")
        || (recv_lower == "marked" && matches!(m, "parse" | "parseInline"))
        || (recv_lower.contains("markdown") && matches!(m, "render" | "renderInline"))
        || (recv_lower == "md" && matches!(m, "render" | "renderInline"))
        || m == "makeHtml"
    {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.markdown-xss",
            "Tainted input rendered to raw HTML via Markdown parser without sanitization.",
            SinkArgScope::Index(0),
        ));
    }
    if matches!(m, "renderSSR" | "render")
        && matches!(recv_lower.as_str(), "carta" | "cartamd")
        && !raw.contains("sanitizer")
    {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.carta-xss",
            "Tainted markdown rendered via Carta without a configured HTML sanitizer.",
            SinkArgScope::Index(0),
        ));
    }

    // Felte DOM reporter (`reporterDom`) inserting unescaped HTML error messages
    if m == "reporterDom" && raw.contains("innerHTML") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.felte-dom-xss",
            "Tainted error message injected as raw HTML via Felte DOM reporter.",
            SinkArgScope::Index(0),
        ));
    }

    // Rich-text editors: svelte-tiptap (`setContent`), svelte-quill (`dangerouslyPasteHTML`)
    if m == "dangerouslyPasteHTML" {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.quill-xss",
            "Tainted HTML pasted into Svelte Quill editor via dangerouslyPasteHTML.",
            SinkArgScope::Last,
        ));
    }
    if m == "setContent" && (c.lower.contains("editor") || c.lower.contains("commands")) {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.tiptap-xss",
            "Tainted HTML passed to Svelte Tiptap editor.commands.setContent.",
            SinkArgScope::Index(0),
        ));
    }

    // @skeletonlabs/skeleton `toastStore.trigger({ message })` / `modalStore.trigger({ body })`
    // (Skeleton renders `message` / `body` via `{@html}` internally!)
    if m == "trigger" && matches!(recv_lower.as_str(), "toaststore" | "modalstore") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.skeleton-html-injection",
            "Tainted content passed to Skeleton toastStore/modalStore (rendered as raw HTML).",
            SinkArgScope::Index(0),
        ));
    }

    // @sveltejs/kit `resolve(event, { transformPageChunk })` HTML injection
    if m == "resolve" && raw.contains("transformPageChunk") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.transform-page-chunk-xss",
            "Dynamic content injected into SSR HTML via SvelteKit transformPageChunk.",
            SinkArgScope::Index(1),
        ));
    }

    // devalue.uneval (outputs executable JS code; unsafe when embedded in `<script>` or eval)
    if m == "uneval" && (c.bare() || recv_lower == "devalue") {
        return Some(hit(
            "CWE-94",
            CWE_MASK_CODE,
            "otto.verifier.svelte.devalue-uneval-code-injection",
            "devalue.uneval produces executable JavaScript source; avoid feeding untrusted data into script execution.",
            SinkArgScope::Index(0),
        ));
    }

    // Raw HTML response `new Response(html, { headers: { 'content-type': 'text/html' } })`
    if m == "Response" && raw.to_ascii_lowercase().contains("text/html") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.html-response-xss",
            "Tainted content returned in text/html Response from SvelteKit endpoint.",
            SinkArgScope::Index(0),
        ));
    }

    None
}

fn sql_and_datastore_sink(c: &SvelteCallee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    let recv_lower = c.recv().to_ascii_lowercase();
    let arg0 = arg_text(raw, 0).unwrap_or_default();

    // Tagged templates (`sql\`SELECT ... ${id}\``, `prisma.$queryRaw\`...\``) are parameterized!
    if is_tagged_template(&arg0) || raw.contains('`') && !raw.contains('(') {
        return None;
    }

    // Drizzle ORM & Kysely `sql.raw(query)`
    if m == "raw" && recv_lower == "sql" {
        return Some(hit(
            "CWE-89",
            CWE_MASK_SQLI,
            "otto.verifier.svelte.sql-raw-injection",
            "Tainted SQL string passed to Drizzle/Kysely sql.raw().",
            SinkArgScope::Index(0),
        ));
    }

    // @prisma/client `$queryRawUnsafe` / `$executeRawUnsafe`
    if matches!(m, "$queryRawUnsafe" | "$executeRawUnsafe") {
        return Some(hit(
            "CWE-89",
            CWE_MASK_SQLI,
            "otto.verifier.svelte.prisma-raw-sql",
            "Tainted SQL string passed to Prisma $queryRawUnsafe/$executeRawUnsafe.",
            SinkArgScope::Index(0),
        ));
    }

    // @sveltejs/adapter-cloudflare D1 (`platform.env.DB.exec(sql)` / `.prepare(sql)`)
    if matches!(m, "exec" | "prepare")
        && (c.lower.contains("platform.env") || recv_lower == "db" || recv_lower == "d1")
    {
        return Some(hit(
            "CWE-89",
            CWE_MASK_SQLI,
            "otto.verifier.svelte.d1-sql-injection",
            "Tainted SQL string passed to Cloudflare D1 exec/prepare.",
            SinkArgScope::Index(0),
        ));
    }

    // @libsql/client (Turso) `execute(sql)`, @neondatabase/serverless `query(sql)`,
    // @vercel/postgres `sql.query(text, params)`, Drizzle `db.execute(sql)`,
    // Remult `SqlDatabase.getDb().execute(sql)`
    if matches!(m, "execute" | "query")
        && (matches!(
            recv_lower.as_str(),
            "db" | "turso" | "libsql" | "client" | "pool" | "sql" | "neon" | "conn" | "getdb"
        ) || c.lower.contains("sqldatabase"))
    {
        return Some(hit(
            "CWE-89",
            CWE_MASK_SQLI,
            "otto.verifier.svelte.sql-injection",
            "Tainted SQL template reaches SvelteKit server database driver.",
            SinkArgScope::Index(0),
        ));
    }

    // @supabase/ssr PostgREST raw filter injection (`supabase.from(...).or(filter)` / `.filter(...)`)
    if matches!(m, "or" | "filter") && c.lower.contains("supabase") {
        return Some(hit(
            "CWE-89",
            CWE_MASK_SQLI,
            "otto.verifier.svelte.supabase-filter-injection",
            "Tainted filter expression reaches Supabase PostgREST query.",
            SinkArgScope::Index(0),
        ));
    }

    // PocketBase filter string injection (`getList`/`getFullList`/`getFirstListItem`)
    if matches!(m, "getList" | "getFullList" | "getFirstListItem")
        && (c.lower.contains("pb.")
            || c.lower.contains("pocketbase")
            || c.lower.contains("collection"))
        && raw.contains("filter")
    {
        return Some(hit(
            "CWE-943",
            MASK_NONE,
            "otto.verifier.svelte.pocketbase-filter-injection",
            "Tainted filter expression reaches PocketBase collection query.",
            SinkArgScope::All,
        ));
    }

    // svelte-apollo raw GraphQL query construction (`gql(str)` when non-tagged call)
    if c.bare() && m == "gql" && raw.contains('(') {
        return Some(hit(
            "CWE-943",
            MASK_NONE,
            "otto.verifier.svelte.graphql-query-injection",
            "Dynamic string passed to svelte-apollo gql() instead of static tagged template.",
            SinkArgScope::Index(0),
        ));
    }

    None
}

fn path_and_storage_sink(c: &SvelteCallee, m: &str, _raw: &str) -> Option<FrameworkSinkHit> {
    let recv_lower = c.recv().to_ascii_lowercase();

    // @sveltejs/kit `$app/server` `kit.read(asset)` / `server.read(asset)` (never bare `read()`)
    if m == "read"
        && matches!(
            recv_lower.as_str(),
            "kit" | "server" | "appserver" | "asset"
        )
    {
        return Some(hit(
            "CWE-22",
            CWE_MASK_PATH,
            "otto.verifier.svelte.kit-read-path-traversal",
            "Tainted asset path passed to SvelteKit $app/server read().",
            SinkArgScope::Index(0),
        ));
    }

    // Cloudflare R2 (`platform.env.BUCKET.get(key)` / `.put(key)` / `.delete(key)`),
    // Netlify Blobs (`blobStore.get(key)`), Supabase Storage (`storage.from(...).download(path)`)
    if matches!(m, "download" | "upload" | "remove" | "createSignedUrl")
        && c.lower.contains("storage")
    {
        return Some(hit(
            "CWE-22",
            CWE_MASK_PATH,
            "otto.verifier.svelte.storage-path-traversal",
            "Tainted key/path passed to storage bucket API.",
            SinkArgScope::Index(0),
        ));
    }
    if matches!(m, "get" | "put" | "delete")
        && (recv_lower.contains("bucket") || recv_lower == "r2" || recv_lower == "blobstore")
    {
        return Some(hit(
            "CWE-22",
            CWE_MASK_PATH,
            "otto.verifier.svelte.bucket-key-traversal",
            "Tainted object key passed to Cloudflare R2 / Netlify Blobs bucket.",
            SinkArgScope::Index(0),
        ));
    }

    None
}

/// Returns true when the URL argument starts with a fixed-origin literal (`https://host.tld/...`)
/// or a same-origin relative path literal (`"/api/..."`, `` `/api/${id}` ``, `"./..."`, `"../..."`),
/// so attacker input cannot hijack the destination host (eliminating SSRF false positives).
pub(super) fn is_fixed_host_or_relative_url_expr(arg: &str) -> bool {
    let t = arg.trim();
    let Some(quote) = t.chars().next().filter(|c| matches!(c, '\'' | '"' | '`')) else {
        return false;
    };
    let rest = &t[1..];
    // Extract the static prefix before any template interpolation `${...}` or closing quote.
    let prefix_end = if quote == '`' {
        rest.find("${")
            .or_else(|| rest.find('`'))
            .unwrap_or(rest.len())
    } else {
        rest.find(quote).unwrap_or(rest.len())
    };
    let prefix = &rest[..prefix_end];

    // Relative same-origin path (`/api/...`, `./...`, `../...`), never protocol-relative `//host`.
    if (prefix.starts_with('/') && !prefix.starts_with("//"))
        || prefix.starts_with("./")
        || prefix.starts_with("../")
    {
        return true;
    }

    // Fixed scheme + host + path delimiter (`https://api.example.com/...`, never `https://${host}`).
    let after_scheme = prefix
        .strip_prefix("https://")
        .or_else(|| prefix.strip_prefix("http://"));
    if let Some(after) = after_scheme {
        if let Some(slash) = after.find('/') {
            let authority = &after[..slash];
            return !authority.is_empty()
                && !authority.contains('@')
                && !authority.contains('?')
                && !authority.contains('#');
        }
    }
    false
}

fn ssrf_and_rpc_sink(c: &SvelteCallee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    let recv_lower = c.recv().to_ascii_lowercase();
    if let Some(arg0) = arg_text(raw, 0) {
        if is_fixed_host_or_relative_url_expr(&arg0) {
            return None;
        }
    }

    // SvelteKit server `event.fetch(url)` / `@tanstack/svelte-query` `fetch(url)` / `svelte-ux` API fetch
    if m == "fetch" && (c.bare() || matches!(recv_lower.as_str(), "event" | "e" | "api")) {
        return Some(hit(
            "CWE-918",
            MASK_NONE,
            "otto.verifier.svelte.ssrf-fetch",
            "Tainted URL reaches SvelteKit/server fetch() (SSRF).",
            SinkArgScope::Index(0),
        ));
    }

    // trpc-sveltekit `createTRPCClient`, @urql/svelte `createClient`, telefunc `telefunc({ url })`
    if matches!(m, "createTRPCClient" | "createClient" | "telefunc")
        && (c.bare() || matches!(recv_lower.as_str(), "trpc" | "urql"))
    {
        return Some(hit(
            "CWE-918",
            MASK_NONE,
            "otto.verifier.svelte.rpc-client-ssrf",
            "Tainted endpoint URL passed to Svelte RPC/GraphQL client.",
            SinkArgScope::Index(0),
        ));
    }

    None
}

fn header_cookie_crypto_sink(
    c: &SvelteCallee,
    m: &str,
    args: &[AbstractValue],
    raw: &str,
) -> Option<FrameworkSinkHit> {
    let recv_lower = c.recv().to_ascii_lowercase();

    // @sveltejs/kit `event.setHeaders(...)` / `response.headers.set(...)` (CWE-113 CRLF)
    if m == "setHeaders" || (m == "set" && recv_lower == "headers") {
        return Some(hit(
            "CWE-113",
            CWE_MASK_CRLF,
            "otto.verifier.svelte.header-injection",
            "Tainted value reaches SvelteKit HTTP response header.",
            SinkArgScope::All,
        ));
    }

    // sveltekit-sse `emit(eventName, data)` CRLF / event injection
    if c.bare() && m == "emit" && args.len() >= 2 {
        return Some(hit(
            "CWE-113",
            CWE_MASK_CRLF,
            "otto.verifier.svelte.sse-event-injection",
            "Tainted event name or payload reaches sveltekit-sse emit().",
            SinkArgScope::Index(0),
        ));
    }

    // @sveltejs/kit `cookies.set(name, value, opts)` / `lucia` / `svelte-kit-sessions` insecure cookie
    if m == "set" && matches!(recv_lower.as_str(), "cookies" | "session") {
        let lower_raw = raw.to_ascii_lowercase();
        if lower_raw.contains("httponly: false")
            || lower_raw.contains("httponly:false")
            || lower_raw.contains("secure: false")
            || lower_raw.contains("secure:false")
        {
            return Some(hit(
                "CWE-614",
                MASK_NONE,
                "otto.verifier.svelte.insecure-cookie-flags",
                "SvelteKit cookies.set() explicitly disables httpOnly or secure flag.",
                SinkArgScope::Unconditional,
            ));
        }
        return Some(hit(
            "CWE-113",
            CWE_MASK_CRLF,
            "otto.verifier.svelte.cookie-injection",
            "Tainted value reaches SvelteKit cookies/session setter.",
            SinkArgScope::Index(1),
        ));
    }

    // oslo / Node crypto weak hash algorithm (`sha1`, `md5`)
    if m == "createHash" {
        if let Some(alg) = const_str(args.first()) {
            if is_weak_hash_algorithm(alg) {
                return Some(hit(
                    "CWE-328",
                    MASK_NONE,
                    "otto.verifier.svelte.weak-hash",
                    "Weak cryptographic hash algorithm (MD5/SHA-1) used in SvelteKit server code.",
                    SinkArgScope::Unconditional,
                ));
            }
        }
    }
    if matches!(m, "sha1" | "md5") && matches!(recv_lower.as_str(), "oslo" | "crypto") {
        return Some(hit(
            "CWE-328",
            MASK_NONE,
            "otto.verifier.svelte.weak-hash",
            "Weak cryptographic hash function (MD5/SHA-1) called.",
            SinkArgScope::Unconditional,
        ));
    }

    None
}

/// Matches Svelte template-level sinks on a single `.svelte` markup line:
/// - `{@html <expr>}` raw HTML injection (CWE-79)
/// - `<svelte:element this={...}>` dynamic tag injection (CWE-79)
/// - `<iframe srcdoc={...}>` / `href={...}` / `formaction={...}` (CWE-79)
/// - `<SvelteMarkdown source={...} />` (CWE-79)
pub(crate) fn match_svelte_template_sink(line: &str) -> Option<FrameworkSinkHit> {
    let trimmed = line.trim();
    if trimmed.contains("{@html ") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.unsanitized-html",
            "Unsanitized expression rendered via Svelte {@html ...} directive.",
            SinkArgScope::All,
        ));
    }
    if trimmed.contains("<svelte:element") && trimmed.contains("this={") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.dynamic-element-tag",
            "Dynamic tag name bound to <svelte:element this={...}> can inject <script>/<iframe>.",
            SinkArgScope::All,
        ));
    }
    if trimmed.contains("srcdoc={") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.iframe-srcdoc-xss",
            "Tainted HTML bound to iframe srcdoc={...} attribute.",
            SinkArgScope::All,
        ));
    }
    if trimmed.contains("href={") || trimmed.contains("formaction={") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.dynamic-href-xss",
            "Dynamic URL bound to href/formaction attribute (allows javascript: URI).",
            SinkArgScope::All,
        ));
    }
    if trimmed.contains("<SvelteMarkdown") && trimmed.contains("source={") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.svelte-markdown-xss",
            "Untrusted markdown source passed to <SvelteMarkdown>.",
            SinkArgScope::All,
        ));
    }
    if trimmed.contains("<enhanced:img") && trimmed.contains("src={") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.enhanced-img-dynamic-src",
            "Dynamic tainted src bound to @sveltejs/enhanced-img <enhanced:img src={...}>.",
            SinkArgScope::All,
        ));
    }
    None
}

/// Matches a Svelte template attribute name (`attr_name`) that accepts raw HTML, executable
/// URLs, or dynamic element tags when bound to a tainted expression.
pub(crate) fn match_svelte_template_attr_sink(attr_name: &str) -> Option<FrameworkSinkHit> {
    let lower = attr_name.trim().to_ascii_lowercase();
    match lower.as_str() {
        "srcdoc" | "innerhtml" | "outerhtml" => Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.template-attr-html-xss",
            "Tainted HTML bound to Svelte template attribute.",
            SinkArgScope::Index(0),
        )),
        "href" | "xlink:href" | "formaction" | "action" | "src" => Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.template-attr-uri-xss",
            "Tainted URI bound to Svelte template attribute (allows javascript:/data: URI).",
            SinkArgScope::Index(0),
        )),
        "this" => Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.dynamic-element-tag",
            "Dynamic tag name bound to <svelte:element this={...}>.",
            SinkArgScope::Index(0),
        )),
        _ => None,
    }
}

/// Matches dangerous DOM / browser / response assignments in Svelte `<script>` blocks.
pub(crate) fn match_svelte_assignment_sink(lhs: &str, _rhs: &str) -> Option<FrameworkSinkHit> {
    let c = SvelteCallee::parse(lhs);
    let m = c.method();
    if matches!(m, "innerHTML" | "outerHTML" | "srcdoc") {
        return Some(hit(
            "CWE-79",
            CWE_MASK_XSS,
            "otto.verifier.svelte.dom-xss-assignment",
            "Tainted content assigned to DOM innerHTML/outerHTML/srcdoc.",
            SinkArgScope::Index(0),
        ));
    }
    if matches!(
        c.path().as_str(),
        "location.href" | "window.location.href" | "window.location"
    ) {
        return Some(hit(
            "CWE-601",
            CWE_MASK_REDIRECT,
            "otto.verifier.svelte.location-redirect",
            "Tainted URL assigned to window.location.href.",
            SinkArgScope::Index(0),
        ));
    }
    if c.path() == "document.cookie" {
        return Some(hit(
            "CWE-113",
            CWE_MASK_CRLF,
            "otto.verifier.svelte.document-cookie",
            "Tainted value written to document.cookie.",
            SinkArgScope::Index(0),
        ));
    }
    None
}
