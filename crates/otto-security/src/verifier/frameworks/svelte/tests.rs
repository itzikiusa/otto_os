//! Unit tests for the Svelte / SvelteKit framework catalog:
//! proves True Positive detection, False Positive refutation (parameterized queries, safe
//! JSON/text responses, fixed-host/relative fetch, non-tainted DOM/component handlers,
//! strict CWE-typed sanitizer isolation, unknown-receiver rejection, and catalog integrity).

use std::collections::HashSet;

use super::super::super::eval::{
    AbstractValue, CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_PATH,
    CWE_MASK_SQLI, CWE_MASK_XSS,
};
use super::super::SinkArgScope;
use super::*;

fn imports(list: &[&str]) -> HashSet<String> {
    list.iter().map(|s| (*s).to_owned()).collect()
}

#[test]
fn catalog_frameworks_count_and_uniqueness() {
    assert!(
        CATALOG_FRAMEWORKS.len() >= 105,
        "Expected >= 105 Svelte frameworks in Round 2, got {}",
        CATALOG_FRAMEWORKS.len()
    );
    let unique: HashSet<&str> = CATALOG_FRAMEWORKS.iter().copied().collect();
    assert_eq!(
        unique.len(),
        CATALOG_FRAMEWORKS.len(),
        "CATALOG_FRAMEWORKS must not contain duplicates"
    );
    // Ensure CSS-only/build-only plugins are excluded.
    assert!(!unique.contains("daisyui"));
    assert!(!unique.contains("@sveltejs/adapter-static"));
    assert!(!unique.contains("@sveltejs/adapter-auto"));
}

#[test]
fn sveltekit_sources_and_overtaint_refutations() {
    // Explicit SvelteKit/adapter/RPC parameter annotations ARE sources.
    assert!(is_svelte_source_param("event: RequestEvent"));
    assert!(is_svelte_source_param("event: PageServerLoadEvent"));
    assert!(is_svelte_source_param("e: ActionEvent"));
    assert!(is_svelte_source_param("req: Request"));
    assert!(is_svelte_source_param("ctx: TRPCContext"));

    // Over-taint FP refutations: unannotated DOM event params & UI MouseEvent are NOT sources.
    assert!(!is_svelte_source_param("event"));
    assert!(!is_svelte_source_param("event: MouseEvent"));
    assert!(!is_svelte_source_param("req"));
    assert!(!is_svelte_source_param("ctx"));
    assert!(!is_svelte_source_param("count: number"));
    assert!(!is_svelte_source_param("config: AppConfig"));

    // Destructured SvelteKit handler params: excludes `locals`, `route`, `platform`, `data`.
    let bound = svelte_source_destructured_bindings(
        "{ request, url, params, cookies, locals, route, platform, data }",
    );
    assert_eq!(bound, vec!["request", "url", "params", "cookies"]);

    let aliased = svelte_source_destructured_bindings("{ url: reqUrl, fetch }");
    assert_eq!(aliased, vec!["reqUrl"]);

    // Ordinary helper destructuring without an anchor key (`request`/`url`/`params`/`cookies`/
    // `searchParams`) MUST NOT be tainted.
    assert!(svelte_source_destructured_bindings("{ query }").is_empty());
    assert!(svelte_source_destructured_bindings("{ body, data }").is_empty());
    assert!(svelte_source_destructured_bindings("{ locals, platform }").is_empty());

    // Stores & Svelte 5 `$app/state`
    assert!(is_svelte_source_member("$page.url.searchParams"));
    assert!(is_svelte_source_member("page.params.slug"));
    assert!(is_svelte_source_member("$navigating.to"));
    assert!(is_svelte_source_member("event.cookies"));
    assert!(is_svelte_source_member("platform.req.headers"));
    assert!(is_svelte_source_member("$querystring"));
    assert!(is_svelte_source_member("route.result.querystring"));
    assert!(is_svelte_source_member("locals.session.data"));
    // Static route pattern, server locals, and platform bindings are NOT tainted members.
    assert!(!is_svelte_source_member("$page.route"));
    assert!(!is_svelte_source_member("page.route.id"));
    assert!(!is_svelte_source_member("event.locals"));
    assert!(!is_svelte_source_member("event.platform"));
    assert!(!is_svelte_source_member("config.apiBase"));

    // Source calls
    assert!(is_svelte_source_call("request.formData", "formData"));
    assert!(is_svelte_source_call("url.searchParams.get", "get"));
    assert!(is_svelte_source_call("event.cookies.get", "get"));
    assert!(is_svelte_source_call("superValidate", "superValidate"));
    assert!(is_svelte_source_call("queryParam", "queryParam"));
    assert!(is_svelte_source_call("locals.auth", "auth"));
    assert!(is_svelte_source_call("loadFlash", "loadFlash"));
    assert!(is_svelte_source_call("persisted", "persisted"));
    assert!(is_svelte_source_call("svelteForms.form", "form"));
    // FP refutations: Svelte 5 `$props()`, bare `form`/`field`, server-verified `lucia.validateSession`,
    // `limiter.check`, and `getContext` MUST NOT be forced tainted.
    assert!(!is_svelte_source_call("$props", "$props"));
    assert!(!is_svelte_source_call("form", "form"));
    assert!(!is_svelte_source_call("field", "field"));
    assert!(!is_svelte_source_call(
        "lucia.validateSession",
        "validateSession"
    ));
    assert!(!is_svelte_source_call("limiter.check", "check"));
    assert!(!is_svelte_source_call("getContext", "getContext"));
}

#[test]
fn svelte_redirect_sinks_tp_and_fp() {
    let args = vec![AbstractValue::ConstInt(302), AbstractValue::Tainted];
    let hit = match_svelte_sink("redirect", "redirect", &args, "redirect(302, next)").unwrap();
    assert_eq!(hit.cwe, "CWE-601");
    assert_eq!(hit.scope, SinkArgScope::Index(1));

    for (fn_txt, m, raw) in [
        ("goto", "goto", "goto(target)"),
        ("navigate", "navigate", "navigate(next)"),
        ("$goto", "$goto", "$goto(next)"),
        ("router.goto", "goto", "router.goto(next)"),
        ("router.push", "push", "router.push(next)"),
    ] {
        let h = match_svelte_sink(fn_txt, m, &[AbstractValue::Tainted], raw).unwrap();
        assert_eq!(h.cwe, "CWE-601", "expected redirect sink for {fn_txt}");
    }

    let auth_hit = match_svelte_sink(
        "signIn",
        "signIn",
        &[AbstractValue::Tainted],
        "signIn('github', { redirectTo: next })",
    )
    .unwrap();
    assert_eq!(auth_hit.cwe, "CWE-601");

    let better_auth_hit = match_svelte_sink(
        "authClient.signIn.social",
        "social",
        &[AbstractValue::Tainted],
        "authClient.signIn.social({ provider: 'github', callbackURL: next })",
    )
    .unwrap();
    assert_eq!(better_auth_hit.cwe, "CWE-601");

    let clerk_hit = match_svelte_sink(
        "redirectToSignIn",
        "redirectToSignIn",
        &[AbstractValue::Tainted],
        "redirectToSignIn({ returnBackUrl: next })",
    )
    .unwrap();
    assert_eq!(clerk_hit.cwe, "CWE-601");

    // FP refutation: Array.prototype.push / String.prototype.replace must NOT fire as redirect!
    assert!(match_svelte_sink(
        "items.push",
        "push",
        &[AbstractValue::Tainted],
        "items.push(x)"
    )
    .is_none());
    assert!(match_svelte_sink(
        "str.replace",
        "replace",
        &[AbstractValue::Tainted],
        "str.replace('a', 'b')"
    )
    .is_none());
}

#[test]
fn svelte_xss_ssr_and_template_sinks_tp_and_fp() {
    for (fn_txt, m, raw) in [
        ("mdsvex.compile", "compile", "mdsvex.compile(userMd)"),
        ("marked.parse", "parse", "marked.parse(bio)"),
        ("md.render", "render", "md.render(comment)"),
        ("converter.makeHtml", "makeHtml", "converter.makeHtml(bio)"),
        ("carta.renderSSR", "renderSSR", "carta.renderSSR(md)"),
        (
            "quill.clipboard.dangerouslyPasteHTML",
            "dangerouslyPasteHTML",
            "quill.clipboard.dangerouslyPasteHTML(0, html)",
        ),
        (
            "editor.commands.setContent",
            "setContent",
            "editor.commands.setContent(html)",
        ),
        (
            "toastStore.trigger",
            "trigger",
            "toastStore.trigger({ message: userMsg })",
        ),
        (
            "resolve",
            "resolve",
            "resolve(event, { transformPageChunk: ({ html }) => html.replace('%x%', user) })",
        ),
    ] {
        let h = match_svelte_sink(fn_txt, m, &[AbstractValue::Tainted], raw).unwrap();
        assert_eq!(h.cwe, "CWE-79", "expected CWE-79 for {fn_txt}");
    }

    // FP refutation: bare `compile(...)` (e.g. validator/Ajv compile) MUST NOT fire as mdsvex XSS.
    assert!(match_svelte_sink(
        "compile",
        "compile",
        &[AbstractValue::Tainted],
        "compile(schema)"
    )
    .is_none());

    // Carta with explicit sanitizer configured is NOT flagged (FP refutation)
    assert!(match_svelte_sink(
        "carta.renderSSR",
        "renderSSR",
        &[AbstractValue::Tainted],
        "carta.renderSSR(md, { sanitizer: DOMPurify.sanitize })"
    )
    .is_none());

    // devalue.uneval is CWE-94, whereas devalue.parse is safe!
    let uneval_hit = match_svelte_sink(
        "devalue.uneval",
        "uneval",
        &[AbstractValue::Tainted],
        "devalue.uneval(data)",
    )
    .unwrap();
    assert_eq!(uneval_hit.cwe, "CWE-94");
    assert!(is_svelte_safe_call("devalue.parse", "parse"));
    assert!(match_svelte_sink(
        "devalue.parse",
        "parse",
        &[AbstractValue::Tainted],
        "devalue.parse(raw)"
    )
    .is_none());

    // Safe JSON/text responders & AST components (FP refutation)
    for safe_fn in [
        "json",
        "text",
        "fail",
        "error",
        "message",
        "setError",
        "actionResult",
        "PortableText",
        "Exmarkdown",
    ] {
        assert!(is_svelte_safe_call(safe_fn, safe_fn));
        assert!(match_svelte_sink(
            safe_fn,
            safe_fn,
            &[AbstractValue::Tainted],
            &format!("{safe_fn}(x)")
        )
        .is_none());
    }

    // Template sinks
    assert_eq!(
        match_svelte_template_sink("<div>{@html userBio}</div>")
            .unwrap()
            .cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_template_sink("<svelte:element this={tagName}>hi</svelte:element>")
            .unwrap()
            .cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_template_sink("<iframe srcdoc={html}></iframe>")
            .unwrap()
            .cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_template_sink("<a href={userUrl}>link</a>")
            .unwrap()
            .cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_template_sink("<SvelteMarkdown source={userMd} />")
            .unwrap()
            .cwe,
        "CWE-79"
    );
    assert!(match_svelte_template_sink("<div>{userBio}</div>").is_none());

    // Template attribute sinks
    assert_eq!(
        match_svelte_template_attr_sink("srcdoc").unwrap().cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_template_attr_sink("href").unwrap().cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_template_attr_sink("formaction").unwrap().cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_template_attr_sink("this").unwrap().cwe,
        "CWE-79"
    );
    assert!(match_svelte_template_attr_sink("class").is_none());
    assert!(match_svelte_template_attr_sink("aria-label").is_none());
}

#[test]
fn svelte_sql_storage_ssrf_cookie_and_crypto_tp_and_fp() {
    for (fn_txt, m, raw, expected_cwe) in [
        (
            "sql.raw",
            "raw",
            "sql.raw('SELECT * FROM u WHERE id=' + id)",
            "CWE-89",
        ),
        (
            "prisma.$queryRawUnsafe",
            "$queryRawUnsafe",
            "prisma.$queryRawUnsafe(q)",
            "CWE-89",
        ),
        (
            "platform.env.DB.exec",
            "exec",
            "platform.env.DB.exec(q)",
            "CWE-89",
        ),
        ("turso.execute", "execute", "turso.execute(q)", "CWE-89"),
        ("sql.query", "query", "sql.query(q, [id])", "CWE-89"),
        (
            "supabase.from('u').or",
            "or",
            "supabase.from('u').or(filter)",
            "CWE-89",
        ),
        (
            "pb.collection('u').getList",
            "getList",
            "pb.collection('u').getList(1, 20, { filter })",
            "CWE-943",
        ),
        ("gql", "gql", "gql('query { ' + q + ' }')", "CWE-943"),
    ] {
        let h = match_svelte_sink(fn_txt, m, &[AbstractValue::Tainted], raw).unwrap();
        assert_eq!(h.cwe, expected_cwe, "mismatch for {fn_txt}");
    }

    // FP refutation: Tagged SQL template (`sql\`SELECT ...\``) and parameterized Kysely builders
    assert!(match_svelte_sink(
        "db.execute",
        "execute",
        &[AbstractValue::Tainted],
        "db.execute(sql`SELECT * FROM u WHERE id = ${id}`)"
    )
    .is_none());
    assert!(is_svelte_safe_call("db.selectFrom", "selectFrom"));

    // Storage / Path: qualified `kit.read` fires, bare `read` does NOT false-positive.
    assert_eq!(
        match_svelte_sink(
            "kit.read",
            "read",
            &[AbstractValue::Tainted],
            "kit.read(userAsset)"
        )
        .unwrap()
        .cwe,
        "CWE-22"
    );
    assert!(match_svelte_sink("read", "read", &[AbstractValue::Tainted], "read(buf)").is_none());
    assert_eq!(
        match_svelte_sink(
            "platform.env.BUCKET.get",
            "get",
            &[AbstractValue::Tainted],
            "platform.env.BUCKET.get(key)"
        )
        .unwrap()
        .cwe,
        "CWE-22"
    );
    assert_eq!(
        match_svelte_sink(
            "supabase.storage.from('a').download",
            "download",
            &[AbstractValue::Tainted],
            "supabase.storage.from('a').download(p)"
        )
        .unwrap()
        .cwe,
        "CWE-22"
    );

    // SSRF TP vs fixed-host & relative-path FP refutation!
    assert_eq!(
        match_svelte_sink(
            "event.fetch",
            "fetch",
            &[AbstractValue::Tainted],
            "event.fetch(userUrl)"
        )
        .unwrap()
        .cwe,
        "CWE-918"
    );
    assert_eq!(
        match_svelte_sink(
            "createTRPCClient",
            "createTRPCClient",
            &[AbstractValue::Tainted],
            "createTRPCClient(userUrl)"
        )
        .unwrap()
        .cwe,
        "CWE-918"
    );
    assert!(match_svelte_sink(
        "event.fetch",
        "fetch",
        &[AbstractValue::Tainted],
        "event.fetch('/api/items/' + id)"
    )
    .is_none());
    assert!(match_svelte_sink(
        "fetch",
        "fetch",
        &[AbstractValue::Tainted],
        "fetch(`https://api.example.com/users/${id}`)"
    )
    .is_none());
    // Protocol-relative `//${host}` IS still SSRF!
    assert_eq!(
        match_svelte_sink(
            "fetch",
            "fetch",
            &[AbstractValue::Tainted],
            "fetch(`//${host}/path`)"
        )
        .unwrap()
        .cwe,
        "CWE-918"
    );

    // Headers / Cookies / Weak Hash
    assert_eq!(
        match_svelte_sink(
            "event.setHeaders",
            "setHeaders",
            &[AbstractValue::Tainted],
            "event.setHeaders({ 'x-v': v })"
        )
        .unwrap()
        .cwe,
        "CWE-113"
    );
    assert_eq!(
        match_svelte_sink(
            "cookies.set",
            "set",
            &[AbstractValue::Tainted],
            "cookies.set('s', v, { httpOnly: false })"
        )
        .unwrap()
        .cwe,
        "CWE-614"
    );
    assert_eq!(
        match_svelte_sink(
            "crypto.createHash",
            "createHash",
            &[AbstractValue::ConstStr("md5".into())],
            "crypto.createHash('md5')"
        )
        .unwrap()
        .cwe,
        "CWE-328"
    );
    assert!(match_svelte_sink(
        "crypto.createHash",
        "createHash",
        &[AbstractValue::ConstStr("sha256".into())],
        "crypto.createHash('sha256')"
    )
    .is_none());
    assert!(is_svelte_safe_call("Argon2id.hash", "hash"));
}

#[test]
fn svelte_sanitizer_cwe_isolation_and_assignments() {
    let imps = imports(&[
        "dompurify",
        "sanitize-html",
        "xss",
        "rehype-sanitize",
        "svelte/escape",
        "escape-html",
        "he",
        "shiki",
    ]);

    for (fn_txt, m) in [
        ("DOMPurify.sanitize", "sanitize"),
        ("sanitizeHtml", "sanitizeHtml"),
        ("filterXSS", "filterXSS"),
        ("xss", "xss"),
        ("rehypeSanitize", "rehypeSanitize"),
        ("escape", "escape"),
        ("escapeHtml", "escapeHtml"),
        ("he.encode", "encode"),
        ("shiki.codeToHtml", "codeToHtml"),
    ] {
        let mask = svelte_sanitizer_mask(fn_txt, m, &imps).unwrap();
        assert_eq!(
            mask, CWE_MASK_XSS,
            "sanitizer {fn_txt} must only set CWE_MASK_XSS"
        );
        assert_eq!(mask & CWE_MASK_SQLI, 0);
        assert_eq!(mask & CWE_MASK_CMDI, 0);
        assert_eq!(mask & CWE_MASK_PATH, 0);
    }

    // Soundness: bare sanitizers without imports AND arbitrary receivers MUST NOT be trusted!
    assert!(svelte_sanitizer_mask("escape", "escape", &HashSet::new()).is_none());
    assert!(svelte_sanitizer_mask("myObj.escapeHtml", "escapeHtml", &imps).is_none());
    assert!(svelte_sanitizer_mask("custom.sanitizeHtml", "sanitizeHtml", &imps).is_none());
    assert!(svelte_sanitizer_mask("myHelper.rehypeSanitize", "rehypeSanitize", &imps).is_none());
    assert!(svelte_sanitizer_mask("foo.codeToHtml", "codeToHtml", &imps).is_none());

    // Schema validators: string parsers are NOT sanitizers, numeric/boolean coercions ARE.
    assert!(svelte_sanitizer_mask("z.string.parse", "parse", &imps).is_none());
    assert_eq!(
        svelte_sanitizer_mask("z.number.parse", "parse", &imps),
        Some(CWE_MASK_ALL_INJECTION)
    );
    assert_eq!(
        svelte_sanitizer_mask("v.toNumber", "toNumber", &imps),
        Some(CWE_MASK_ALL_INJECTION)
    );
    assert_eq!(
        svelte_sanitizer_mask("yup.number.cast", "cast", &imps),
        Some(CWE_MASK_ALL_INJECTION)
    );
    assert_eq!(
        svelte_sanitizer_mask("ark.number.assert", "assert", &imps),
        Some(CWE_MASK_ALL_INJECTION)
    );
    assert_eq!(
        svelte_sanitizer_mask("encodeURIComponent", "encodeURIComponent", &imps),
        Some(CWE_MASK_CRLF)
    );

    // Assignment sinks
    assert_eq!(
        match_svelte_assignment_sink("el.innerHTML", "bio")
            .unwrap()
            .cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_assignment_sink("window.location.href", "next")
            .unwrap()
            .cwe,
        "CWE-601"
    );
    assert_eq!(
        match_svelte_assignment_sink("document.cookie", "val")
            .unwrap()
            .cwe,
        "CWE-113"
    );
    assert!(match_svelte_assignment_sink("el.textContent", "bio").is_none());

    // Prefilter parity checks
    for snippet in [
        "<div>{@html bio}</div>",
        "<svelte:element this={tag}>x</svelte:element>",
        "<iframe srcdoc={html}></iframe>",
        "<a href={u}>x</a>",
        "throw redirect(302, next);",
        "goto(next)",
        "$goto(next)",
        "mdsvex.compile(src)",
        "marked.parse(bio)",
        "md.render(comment)",
        "toastStore.trigger({ message: bio })",
        "sql.raw(q)",
        "prisma.$queryRawUnsafe(q)",
        "SqlDatabase.getDb().execute(q)",
        "kit.read(asset)",
        "platform.env.BUCKET.get(key)",
        "event.fetch(url)",
        "event.setHeaders({ x: v })",
        "cookies.set('s', v, { httpOnly: false })",
        "crypto.createHash('md5')",
        "el.innerHTML = bio;",
        "window.location.href = next;",
    ] {
        assert!(
            might_contain_svelte_sink(snippet),
            "prefilter missed sink snippet: {snippet}"
        );
    }
    assert!(!might_contain_svelte_sink("const sum = a + b;"));

    assert!(is_svelte_safe_call("m.greeting", "greeting"));
    assert!(is_svelte_safe_call("toast.success", "success"));
    assert!(is_svelte_safe_call("remult.repo(User).find", "find"));
    assert_eq!(
        match_svelte_sink(
            "SqlDatabase.getDb().execute",
            "execute",
            &[AbstractValue::Tainted],
            "SqlDatabase.getDb().execute(rawSql)"
        )
        .unwrap()
        .cwe,
        "CWE-89"
    );
}

#[test]
fn round2_svelte_adapters_auth_rich_content_realtime_and_sanitizers_tp_and_fp() {
    // 1. Bun / Deno / AWS adapters + enhanced-img + sveltekit-og
    assert_eq!(
        match_svelte_sink(
            "Bun.spawn",
            "spawn",
            &[AbstractValue::Tainted],
            "Bun.spawn(cmd)"
        )
        .unwrap()
        .cwe,
        "CWE-78"
    );
    assert_eq!(
        match_svelte_sink("Bun.file", "file", &[AbstractValue::Tainted], "Bun.file(p)")
            .unwrap()
            .cwe,
        "CWE-22"
    );
    assert_eq!(
        match_svelte_sink(
            "Deno.Command",
            "Command",
            &[AbstractValue::Tainted],
            "Deno.Command(cmd)"
        )
        .unwrap()
        .cwe,
        "CWE-78"
    );
    assert_eq!(
        match_svelte_sink(
            "Deno.readTextFile",
            "readTextFile",
            &[AbstractValue::Tainted],
            "Deno.readTextFile(p)"
        )
        .unwrap()
        .cwe,
        "CWE-22"
    );
    assert!(is_svelte_source_param("event: APIGatewayProxyEventV2"));
    assert!(is_svelte_source_member(
        "platform.lambdaEvent.queryStringParameters"
    ));
    assert_eq!(
        match_svelte_template_sink("<enhanced:img src={userImg} alt=\"x\" />")
            .unwrap()
            .cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_sink(
            "ImageResponse",
            "ImageResponse",
            &[AbstractValue::Tainted],
            "ImageResponse(html)"
        )
        .unwrap()
        .cwe,
        "CWE-79"
    );

    // 2. Auth0 / Firebase / Appwrite / iron-session / Turnstile / UploadThing
    assert_eq!(
        match_svelte_sink(
            "auth0.loginWithRedirect",
            "loginWithRedirect",
            &[AbstractValue::Tainted],
            "auth0.loginWithRedirect({ appState: { targetUrl: next } })"
        )
        .unwrap()
        .cwe,
        "CWE-601"
    );
    assert_eq!(
        match_svelte_sink(
            "account.createOAuth2Session",
            "createOAuth2Session",
            &[AbstractValue::Tainted],
            "account.createOAuth2Session('github', successUrl, failUrl)"
        )
        .unwrap()
        .cwe,
        "CWE-601"
    );
    assert_eq!(
        match_svelte_sink(
            "signInWithRedirect",
            "signInWithRedirect",
            &[AbstractValue::Tainted],
            "signInWithRedirect(auth, provider)"
        )
        .unwrap()
        .cwe,
        "CWE-601"
    );
    assert_eq!(
        match_svelte_sink(
            "getIronSession",
            "getIronSession",
            &[AbstractValue::Tainted],
            "getIronSession(cookies, { cookieOptions: { httpOnly: false } })"
        )
        .unwrap()
        .cwe,
        "CWE-614"
    );
    // FP refutation: secure iron-session config is NOT flagged as CWE-614
    assert!(match_svelte_sink(
        "getIronSession",
        "getIronSession",
        &[AbstractValue::Tainted],
        "getIronSession(cookies, { cookieOptions: { httpOnly: true, secure: true } })"
    )
    .is_none());
    assert!(is_svelte_source_call("getIronSession", "getIronSession"));
    assert!(is_svelte_safe_call("turnstile.verify", "verify"));
    assert_eq!(
        match_svelte_sink(
            "storage.getFileDownload",
            "getFileDownload",
            &[AbstractValue::Tainted],
            "storage.getFileDownload('b', fileId)"
        )
        .unwrap()
        .cwe,
        "CWE-22"
    );
    assert_eq!(
        match_svelte_sink(
            "utapi.deleteFiles",
            "deleteFiles",
            &[AbstractValue::Tainted],
            "utapi.deleteFiles(key)"
        )
        .unwrap()
        .cwe,
        "CWE-22"
    );
    // Firebase Storage `ref(storage, userPath)` (checks arg 1) & prefilter parity
    let fb_ref = match_svelte_sink(
        "ref",
        "ref",
        &[AbstractValue::Unknown, AbstractValue::Tainted],
        "ref(storage, userPath)",
    )
    .unwrap();
    assert_eq!(fb_ref.cwe, "CWE-22");
    assert_eq!(fb_ref.scope, SinkArgScope::Index(1));
    assert!(might_contain_svelte_sink("ref(storage, userPath)"));
    // `socket.on(...)` returns the Socket receiver, never the event payload (FP refutation)
    assert!(!is_svelte_source_call("socket.on", "on"));

    // 3. KaTeX / Mermaid / Lexical / Milkdown / remark-html / rehype-raw / Email / Resend
    assert_eq!(
        match_svelte_sink(
            "katex.renderToString",
            "renderToString",
            &[AbstractValue::Tainted],
            "katex.renderToString(tex, { trust: true })"
        )
        .unwrap()
        .cwe,
        "CWE-79"
    );
    // FP refutation: default KaTeX (`trust` omitted / false) is SAFE
    assert!(match_svelte_sink(
        "katex.renderToString",
        "renderToString",
        &[AbstractValue::Tainted],
        "katex.renderToString(tex)"
    )
    .is_none());
    assert_eq!(
        match_svelte_sink(
            "mermaid.initialize",
            "initialize",
            &[],
            "mermaid.initialize({ securityLevel: 'loose' })"
        )
        .unwrap()
        .cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_sink(
            "mermaid.render",
            "render",
            &[AbstractValue::ConstStr("g".into()), AbstractValue::Tainted],
            "mermaid.render('g', userDef)"
        )
        .unwrap()
        .cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_sink(
            "$generateNodesFromDOM",
            "$generateNodesFromDOM",
            &[AbstractValue::Tainted],
            "$generateNodesFromDOM(editor, dom)"
        )
        .unwrap()
        .cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_sink(
            "milkdown.replaceAll",
            "replaceAll",
            &[AbstractValue::Tainted],
            "milkdown.replaceAll(md)"
        )
        .unwrap()
        .cwe,
        "CWE-79"
    );
    assert_eq!(
        match_svelte_sink(
            "remarkHtml",
            "remarkHtml",
            &[],
            "remarkHtml({ sanitize: false })"
        )
        .unwrap()
        .cwe,
        "CWE-79"
    );
    // FP refutation: default remarkHtml() is SAFE
    assert!(match_svelte_sink("remarkHtml", "remarkHtml", &[], "remarkHtml()").is_none());
    assert_eq!(
        match_svelte_sink("processor.use", "use", &[], "processor.use(rehypeRaw)")
            .unwrap()
            .cwe,
        "CWE-79"
    );
    // FP refutation: rehypeRaw paired with rehypeSanitize is exempted
    assert!(match_svelte_sink(
        "processor.use",
        "use",
        &[],
        "processor.use(rehypeRaw).use(rehypeSanitize)"
    )
    .is_none());
    assert_eq!(
        match_svelte_sink(
            "resend.emails.send",
            "send",
            &[AbstractValue::Tainted],
            "resend.emails.send({ to: 'a@b.c', html: body })"
        )
        .unwrap()
        .cwe,
        "CWE-79"
    );
    // FP refutation: plain-text Resend email without `html` is SAFE
    assert!(match_svelte_sink(
        "resend.emails.send",
        "send",
        &[AbstractValue::Tainted],
        "resend.emails.send({ to: 'a@b.c', text: body })"
    )
    .is_none());
    assert_eq!(
        match_svelte_sink(
            "svelteEmail.render",
            "render",
            &[AbstractValue::Tainted],
            "svelteEmail.render({ template: Welcome, props })"
        )
        .unwrap()
        .cwe,
        "CWE-79"
    );

    // 4. Realtime / RPC clients (TP vs fixed-host FP) + server SQL/Redis + i18n
    assert_eq!(
        match_svelte_sink(
            "ApolloClient",
            "ApolloClient",
            &[AbstractValue::Tainted],
            "ApolloClient(userUri)"
        )
        .unwrap()
        .cwe,
        "CWE-918"
    );
    assert_eq!(
        match_svelte_sink("io", "io", &[AbstractValue::Tainted], "io(userWsUrl)")
            .unwrap()
            .cwe,
        "CWE-918"
    );
    // FP refutation: fixed-host Socket.IO / PartySocket URL is NOT SSRF
    assert!(match_svelte_sink(
        "io",
        "io",
        &[AbstractValue::Tainted],
        "io(`https://ws.example.com/room/${room}`)"
    )
    .is_none());
    assert!(is_svelte_safe_call("useQuery", "useQuery"));
    assert!(is_svelte_safe_call("t.get", "get"));
    assert!(is_svelte_safe_call("LL.greeting", "greeting"));
    assert_eq!(
        match_svelte_sink(
            "sqlite.prepare",
            "prepare",
            &[AbstractValue::Tainted],
            "sqlite.prepare(q)"
        )
        .unwrap()
        .cwe,
        "CWE-89"
    );
    assert_eq!(
        match_svelte_sink(
            "pgPool.query",
            "query",
            &[AbstractValue::Tainted],
            "pgPool.query(q)"
        )
        .unwrap()
        .cwe,
        "CWE-89"
    );
    assert_eq!(
        match_svelte_sink(
            "redis.eval",
            "eval",
            &[AbstractValue::Tainted],
            "redis.eval(lua, 0)"
        )
        .unwrap()
        .cwe,
        "CWE-943"
    );

    // 5. Round 2 CWE-typed sanitizers & strict isolation
    let r2_imps = imports(&["highlight.js", "xss-filters", "sanitize-filename"]);
    assert_eq!(
        svelte_sanitizer_mask("hljs.highlight", "highlight", &r2_imps),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        svelte_sanitizer_mask("xssFilters.inHTMLData", "inHTMLData", &r2_imps),
        Some(CWE_MASK_XSS)
    );
    let path_mask =
        svelte_sanitizer_mask("sanitizeFilename", "sanitizeFilename", &r2_imps).unwrap();
    assert_eq!(path_mask, CWE_MASK_PATH);
    assert_eq!(path_mask & CWE_MASK_XSS, 0);
    assert_eq!(path_mask & CWE_MASK_SQLI, 0);
    // Unimported bare sanitizeFilename MUST NOT be trusted
    assert!(
        svelte_sanitizer_mask("sanitizeFilename", "sanitizeFilename", &HashSet::new()).is_none()
    );

    // 6. Round 2 prefilter parity
    for snippet in [
        "Bun.spawn(cmd)",
        "Deno.Command(cmd)",
        "Deno.readTextFile(p)",
        "auth0.loginWithRedirect({ targetUrl: u })",
        "account.createOAuth2Session('g', u)",
        "ImageResponse(html)",
        "katex.renderToString(tex, { trust: true })",
        "mermaid.render('g', def)",
        "remarkHtml({ sanitize: false })",
        "processor.use(rehypeRaw)",
        "resend.emails.send({ html })",
        "utapi.deleteFiles(k)",
        "sqlite.prepare(q)",
        "pgPool.query(q)",
        "redis.eval(lua, 0)",
        "<enhanced:img src={u} />",
    ] {
        assert!(
            might_contain_svelte_sink(snippet),
            "prefilter missed Round 2 Svelte sink: {snippet}"
        );
    }
}

#[test]
fn round4_adversarial_wrong_cwe_sanitizers_and_collision_guards() {
    let imps = imports(&[
        "dompurify",
        "sanitize-html",
        "xss",
        "xss-filters",
        "rehype-sanitize",
        "svelte/escape",
        "escape-html",
        "he",
        "shiki",
        "highlight.js",
        "sanitize-filename",
    ]);

    // Wrong-CWE isolation across all sanitizer families
    let xss_san = AbstractValue::Sanitized(
        svelte_sanitizer_mask("DOMPurify.sanitize", "sanitize", &imps).unwrap(),
    );
    assert!(xss_san.is_provably_safe_for(CWE_MASK_XSS));
    assert!(xss_san.is_tainted_for(CWE_MASK_SQLI));
    assert!(xss_san.is_tainted_for(CWE_MASK_CMDI));
    assert!(xss_san.is_tainted_for(CWE_MASK_PATH));
    assert!(xss_san.is_tainted_for(0)); // SSRF / NoSQL

    let sql_san = AbstractValue::Sanitized(
        svelte_sanitizer_mask("sql.identifier", "identifier", &imps).unwrap(),
    );
    assert!(sql_san.is_provably_safe_for(CWE_MASK_SQLI));
    assert!(sql_san.is_tainted_for(CWE_MASK_XSS));
    assert!(sql_san.is_tainted_for(CWE_MASK_CMDI));
    assert!(sql_san.is_tainted_for(CWE_MASK_PATH));

    let path_san = AbstractValue::Sanitized(
        svelte_sanitizer_mask("sanitizeFilename", "sanitizeFilename", &imps).unwrap(),
    );
    assert!(path_san.is_provably_safe_for(CWE_MASK_PATH));
    assert!(path_san.is_tainted_for(CWE_MASK_XSS));
    assert!(path_san.is_tainted_for(CWE_MASK_SQLI));
    assert!(path_san.is_tainted_for(CWE_MASK_CMDI));

    let crlf_san = AbstractValue::Sanitized(
        svelte_sanitizer_mask("encodeURIComponent", "encodeURIComponent", &imps).unwrap(),
    );
    assert!(crlf_san.is_provably_safe_for(CWE_MASK_CRLF));
    assert!(crlf_san.is_tainted_for(CWE_MASK_XSS));
    assert!(crlf_san.is_tainted_for(CWE_MASK_SQLI));
    assert!(crlf_san.is_tainted_for(0));

    // Arbitrary receivers & unimported bare names MUST return None
    assert!(svelte_sanitizer_mask("helper.highlight", "highlight", &imps).is_none());
    assert!(svelte_sanitizer_mask("custom.inHTMLData", "inHTMLData", &imps).is_none());
    assert!(svelte_sanitizer_mask("obj.sanitizeFilename", "sanitizeFilename", &imps).is_none());
    assert!(svelte_sanitizer_mask("highlight", "highlight", &HashSet::new()).is_none());
    assert!(svelte_sanitizer_mask("inHTMLData", "inHTMLData", &HashSet::new()).is_none());

    // Collision / non-taint / safe-API guards
    assert!(!is_svelte_source_param("event: KeyboardEvent"));
    assert!(!is_svelte_source_call("socket.on", "on"));
    assert!(!is_svelte_source_call("$props", "$props"));
    assert!(match_svelte_sink(
        "compile",
        "compile",
        &[AbstractValue::Tainted],
        "compile(x)"
    )
    .is_none());
    assert!(match_svelte_sink("read", "read", &[AbstractValue::Tainted], "read(x)").is_none());
    assert!(match_svelte_sink(
        "katex.renderToString",
        "renderToString",
        &[AbstractValue::Tainted],
        "katex.renderToString(expr)"
    )
    .is_none());
    assert!(match_svelte_sink(
        "resend.emails.send",
        "send",
        &[AbstractValue::Tainted],
        "resend.emails.send({ to: 'x@y.z', text: msg })"
    )
    .is_none());
}

#[test]
fn round5_prefilter_completeness_and_catalog_integrity() {
    // 1. Catalog integrity: >= 111 unique, trimmed, generic entries.
    assert!(CATALOG_FRAMEWORKS.len() >= 111);
    let mut seen = HashSet::new();
    for &entry in CATALOG_FRAMEWORKS {
        let trimmed = entry.trim();
        assert!(
            !trimmed.is_empty() && trimmed == entry,
            "bad entry: {entry:?}"
        );
        assert!(
            seen.insert(entry),
            "duplicate Svelte catalog entry: {entry}"
        );
        let lower = entry.to_ascii_lowercase();
        assert!(
            !lower.contains("otto_")
                && !lower.contains("juiceshop")
                && !lower.contains("benchmarktest"),
            "repo-specific entry forbidden: {entry}"
        );
    }

    // 2. Programmatic matcher <-> prefilter parity across all modeled Svelte CWE categories.
    let cases: &[(&str, &str, &[AbstractValue], &str, &str)] = &[
        (
            "redirect",
            "redirect",
            &[AbstractValue::ConstInt(302), AbstractValue::Tainted],
            "redirect(302, next)",
            "CWE-601",
        ),
        (
            "goto",
            "goto",
            &[AbstractValue::Tainted],
            "goto(next)",
            "CWE-601",
        ),
        (
            "mdsvex.compile",
            "compile",
            &[AbstractValue::Tainted],
            "mdsvex.compile(src)",
            "CWE-79",
        ),
        (
            "marked.parse",
            "parse",
            &[AbstractValue::Tainted],
            "marked.parse(bio)",
            "CWE-79",
        ),
        (
            "katex.renderToString",
            "renderToString",
            &[AbstractValue::Tainted],
            "katex.renderToString(tex, { trust: true })",
            "CWE-79",
        ),
        (
            "devalue.uneval",
            "uneval",
            &[AbstractValue::Tainted],
            "devalue.uneval(data)",
            "CWE-94",
        ),
        (
            "sql.raw",
            "raw",
            &[AbstractValue::Tainted],
            "sql.raw(q)",
            "CWE-89",
        ),
        (
            "prisma.$queryRawUnsafe",
            "$queryRawUnsafe",
            &[AbstractValue::Tainted],
            "prisma.$queryRawUnsafe(q)",
            "CWE-89",
        ),
        (
            "redis.eval",
            "eval",
            &[AbstractValue::Tainted],
            "redis.eval(lua, 0)",
            "CWE-943",
        ),
        (
            "pb.collection('u').getList",
            "getList",
            &[AbstractValue::Tainted],
            "pb.collection('u').getList(1, 20, { filter })",
            "CWE-943",
        ),
        (
            "Bun.spawn",
            "spawn",
            &[AbstractValue::Tainted],
            "Bun.spawn(cmd)",
            "CWE-78",
        ),
        (
            "Deno.Command",
            "Command",
            &[AbstractValue::Tainted],
            "Deno.Command(cmd)",
            "CWE-78",
        ),
        (
            "kit.read",
            "read",
            &[AbstractValue::Tainted],
            "kit.read(asset)",
            "CWE-22",
        ),
        (
            "ref",
            "ref",
            &[AbstractValue::Unknown, AbstractValue::Tainted],
            "ref(storage, path)",
            "CWE-22",
        ),
        (
            "event.fetch",
            "fetch",
            &[AbstractValue::Tainted],
            "event.fetch(userUrl)",
            "CWE-918",
        ),
        (
            "event.setHeaders",
            "setHeaders",
            &[AbstractValue::Tainted],
            "event.setHeaders({ x: v })",
            "CWE-113",
        ),
        (
            "cookies.set",
            "set",
            &[AbstractValue::Tainted],
            "cookies.set('s', v, { httpOnly: false })",
            "CWE-614",
        ),
        (
            "crypto.createHash",
            "createHash",
            &[AbstractValue::ConstStr("md5".into())],
            "crypto.createHash('md5')",
            "CWE-328",
        ),
    ];
    for &(func_txt, m, args, snippet, expected_cwe) in cases {
        let hit = match_svelte_sink(func_txt, m, args, snippet)
            .unwrap_or_else(|| panic!("expected Svelte sink for {func_txt}"));
        assert_eq!(hit.cwe, expected_cwe, "CWE mismatch for {func_txt}");
        if matches!(
            expected_cwe,
            "CWE-918" | "CWE-943" | "CWE-327" | "CWE-328" | "CWE-614"
        ) {
            assert_eq!(
                hit.mask, 0,
                "{expected_cwe} must keep mask == 0 for {func_txt}"
            );
        }
        assert!(
            might_contain_svelte_sink(snippet),
            "prefilter missed Svelte sink snippet: {snippet}"
        );
    }

    // 3. Template & assignment sinks also pass prefilter.
    for line in [
        "<div>{@html bio}</div>",
        "<svelte:element this={tag}>x</svelte:element>",
        "<iframe srcdoc={html}></iframe>",
        "<a href={u}>link</a>",
        "<SvelteMarkdown source={md} />",
        "<enhanced:img src={img} />",
    ] {
        assert!(
            match_svelte_template_sink(line).is_some(),
            "expected template sink: {line}"
        );
        assert!(
            might_contain_svelte_sink(line),
            "prefilter missed template sink: {line}"
        );
    }

    // 4. Clean non-sink code is rejected by prefilter.
    assert!(!might_contain_svelte_sink(
        "const total = items.reduce((a, b) => a + b, 0);"
    ));
}
