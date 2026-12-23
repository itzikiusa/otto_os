//! Unit tests for the JS / TS / Angular framework catalog.
//!
//! Covers all original catalog tests (0 regressions) plus True Positive detection and False
//! Positive refutation for every newly added framework/library, sanitizer isolation, and
//! `CATALOG_FRAMEWORKS` integrity (`>= 82`, zero duplicates).

use std::collections::HashSet;

use super::super::super::eval::{
    AbstractValue, CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_SQLI,
    CWE_MASK_XSS,
};
use super::super::SinkArgScope;
use super::callee::{arg_text, is_tagged_template, Callee};
use super::*;

fn t() -> AbstractValue {
    AbstractValue::Tainted
}
fn s(v: &str) -> AbstractValue {
    AbstractValue::ConstStr(v.to_owned())
}
fn n(v: i64) -> AbstractValue {
    AbstractValue::ConstInt(v)
}
fn mname(f: &str) -> &str {
    f.rsplit(['.', ':', '>']).next().unwrap_or(f).trim()
}

/// Simulates the polyglot wiring: the CWE fires when the sink is unconditional or any
/// relevant argument is tainted for the sink's mask.
fn fires(func: &str, args: &[AbstractValue], raw: &str) -> Option<&'static str> {
    let h = match_jsts_sink(func, mname(func), args, raw)?;
    if h.scope == SinkArgScope::Unconditional {
        return Some(h.cwe);
    }
    let rel = h.relevant_args(None, args);
    rel.iter()
        .any(|v| v.is_tainted_for(h.mask))
        .then_some(h.cwe)
}

fn src_call(func: &str) -> bool {
    is_jsts_source_call(func, mname(func))
}

fn san(func: &str) -> Option<u32> {
    jsts_sanitizer_mask(func, mname(func), &HashSet::new())
}

fn san_with(func: &str, imports: &[&str]) -> Option<u32> {
    let set: HashSet<String> = imports.iter().map(|s| (*s).to_owned()).collect();
    jsts_sanitizer_mask(func, mname(func), &set)
}

// ---------------- 0. Catalog Metadata Integrity ----------------

#[test]
fn catalog_frameworks_count_and_uniqueness() {
    assert!(
        CATALOG_FRAMEWORKS.len() >= 82,
        "expected >= 82 JS/TS/Angular frameworks, got {}",
        CATALOG_FRAMEWORKS.len()
    );
    let mut seen = HashSet::new();
    for &fw in CATALOG_FRAMEWORKS {
        assert!(!fw.trim().is_empty(), "empty framework name in catalog");
        let lower = fw.to_ascii_lowercase();
        assert!(
            seen.insert(lower),
            "duplicate framework entry in CATALOG_FRAMEWORKS: {fw}"
        );
    }
}

// ---------------- 1. Express ----------------

#[test]
fn express_sources() {
    for m in [
        "req.query.id",
        "req.query['id']",
        "req.body.name",
        "req.params.id",
        "req.headers['x-forwarded-for']",
        "req.cookies.session",
        "req.originalUrl",
        "this.req.query?.q",
    ] {
        assert!(is_jsts_source_member(m), "{m}");
    }
    assert!(src_call("req.get"));
    assert!(src_call("req.header"));
    assert!(src_call("req.param"));
    for m in [
        "req.user.id",
        "req.session.userId",
        "req.signedCookies.sid",
        "req.app.locals",
    ] {
        assert!(!is_jsts_source_member(m), "{m}");
    }
}

#[test]
fn express_sinks_and_safe_responders() {
    assert_eq!(fires("res.send", &[t()], "(html)"), Some("CWE-79"));
    assert_eq!(
        fires("res.status(200).send", &[t()], "(html)"),
        Some("CWE-79")
    );
    assert_eq!(fires("res.write", &[t()], "(x)"), Some("CWE-79"));
    assert_eq!(fires("res.end", &[t()], "(x)"), Some("CWE-79"));
    assert_eq!(fires("res.json", &[t()], "(x)"), None);
    assert_eq!(fires("res.jsonp", &[t()], "(x)"), None);
    assert_eq!(fires("res.send", &[t()], "({ q: req.query.q })"), None);
    assert_eq!(fires("res.type('json').send", &[t()], "(x)"), None);
    assert_eq!(fires("res.redirect", &[t()], "(url)"), Some("CWE-601"));
    assert_eq!(
        fires("res.redirect", &[n(301), t()], "(301, url)"),
        Some("CWE-601")
    );
    assert_eq!(
        fires("res.redirect", &[n(301), s("/home")], "(301, '/home')"),
        None
    );
    assert_eq!(
        fires("res.redirect", &[t(), n(302)], "(url, 302)"),
        Some("CWE-601")
    );
    // Non-const status var + tainted URL falls back to `All` (never refutes!).
    assert_eq!(
        fires("res.redirect", &[AbstractValue::Clean, t()], "(code, url)"),
        Some("CWE-601")
    );
    assert_eq!(fires("res.location", &[t()], "(u)"), Some("CWE-601"));
    assert_eq!(
        fires("res.setHeader", &[s("Location"), t()], "('Location', u)"),
        Some("CWE-601")
    );
    assert_eq!(
        fires("res.setHeader", &[s("X-Trace"), t()], "('X-Trace', u)"),
        None
    );
    assert_eq!(fires("res.sendFile", &[t()], "(p)"), Some("CWE-22"));
    assert_eq!(
        fires("res.sendFile", &[t()], "(p, { root: __dirname })"),
        None
    );
    assert_eq!(fires("res.download", &[t()], "(p)"), Some("CWE-22"));
    // `res.render(view, data)`: data is auto-escaped, only the view name matters.
    assert_eq!(
        fires("res.render", &[s("index"), t()], "('index', { q })"),
        None
    );
    assert_eq!(fires("res.render", &[t()], "(view)"), Some("CWE-22"));
}

// ---------------- 2. Next.js ----------------

#[test]
fn nextjs_sources_and_sinks() {
    assert!(src_call("searchParams.get"));
    assert!(src_call("request.nextUrl.searchParams.get"));
    assert!(src_call("useSearchParams().get"));
    assert!(src_call("cookies().get"));
    assert!(src_call("headers().get"));
    assert!(src_call("request.headers.get"));
    assert!(src_call("request.json"));
    assert!(src_call("req.formData"));
    assert!(src_call("useParams"));
    assert!(!src_call("response.json"));
    assert!(!src_call("response.headers.get"));
    assert!(is_jsts_source_member("router.query.next"));
    assert!(is_jsts_source_member("context.query.id"));
    assert!(is_jsts_source_member("request.nextUrl.pathname"));
    assert!(is_jsts_source_param("{ params, searchParams }: PageProps"));
    assert_eq!(
        fires("NextResponse.redirect", &[t()], "(new URL(next))"),
        Some("CWE-601")
    );
    assert_eq!(fires("redirect", &[t()], "(next)"), Some("CWE-601"));
    // TanStack Router: `to` is a route of the app, `href` can be any site.
    let route = "({ to: '/$owner', params: { owner }, replace: true })";
    assert_eq!(fires("redirect", &[t()], route), None);
    assert_eq!(
        fires("redirect", &[t()], "({ href: next })"),
        Some("CWE-601")
    );
    assert_eq!(
        fires("permanentRedirect", &[t()], "(next)"),
        Some("CWE-601")
    );
    assert_eq!(fires("NextResponse.json", &[t()], "({ q })"), None);
    assert_eq!(fires("Response.json", &[t()], "(data)"), None);
    assert_eq!(
        fires(
            "NextResponse",
            &[t(), AbstractValue::Unknown],
            "(html, { headers: { 'Content-Type': 'text/html' } })"
        ),
        Some("CWE-79")
    );
    assert_eq!(fires("NextResponse", &[t()], "(body)"), None);
}

// ---------------- 3. React ----------------

#[test]
fn react_raw_html_props() {
    assert_eq!(
        fires(
            "React.createElement",
            &[s("div"), t()],
            "('div', { dangerouslySetInnerHTML: { __html: html } })"
        ),
        Some("CWE-79")
    );
    assert_eq!(
        fires(
            "React.createElement",
            &[s("div"), t()],
            "('div', { title })"
        ),
        None
    );
    // ReactDOMServer escapes element children; it is not a sink on its own.
    assert_eq!(
        fires("ReactDOMServer.renderToString", &[t()], "(<App q={q} />)"),
        None
    );
    assert_eq!(san("DOMPurify.sanitize"), Some(CWE_MASK_XSS));
    assert!(is_jsts_source_member("window.location.search"));
    assert!(is_jsts_source_member("document.cookie"));
    assert!(src_call("useLocation"));
    assert_eq!(
        match_jsts_assignment_sink("el.innerHTML", "html").map(|h| h.cwe),
        Some("CWE-79")
    );
}

// ---------------- 4. Angular Ecosystem ----------------

#[test]
fn angular_sources_and_sinks() {
    for m in [
        "this.route.snapshot.queryParams.q",
        "this.activatedRoute.snapshot.params['id']",
        "route.snapshot.fragment",
        "this.route.queryParams",
    ] {
        assert!(is_jsts_source_member(m), "{m}");
    }
    assert!(src_call("this.route.snapshot.paramMap.get"));
    assert!(src_call("this.route.snapshot.queryParamMap.get"));
    assert!(!is_jsts_source_member("this.route.snapshot.data.title"));
    for b in [
        "this.sanitizer.bypassSecurityTrustHtml",
        "this.sanitizer.bypassSecurityTrustScript",
        "this.sanitizer.bypassSecurityTrustUrl",
        "this.sanitizer.bypassSecurityTrustResourceUrl",
        "this.sanitizer.bypassSecurityTrustStyle",
    ] {
        assert_eq!(fires(b, &[t()], "(v)"), Some("CWE-79"), "{b}");
    }
    assert_eq!(
        fires("this.router.navigateByUrl", &[t()], "(u)"),
        Some("CWE-601")
    );
    assert_eq!(
        fires(
            "this.renderer.setProperty",
            &[AbstractValue::Unknown, s("innerHTML"), t()],
            "(el, 'innerHTML', v)"
        ),
        Some("CWE-79")
    );
    assert_eq!(
        fires(
            "this.renderer.setProperty",
            &[AbstractValue::Unknown, s("textContent"), t()],
            "(el, 'textContent', v)"
        ),
        None
    );
    assert_eq!(
        match_jsts_assignment_sink("this.el.nativeElement.innerHTML", "v").map(|h| h.cwe),
        Some("CWE-79")
    );
    // Angular `DomSanitizer.sanitize(SecurityContext, v)`: arg 0 is a context, never a sanitizer.
    assert_eq!(san("this.sanitizer.sanitize"), None);
    // Browser HttpClient is not server-side SSRF.
    assert_eq!(fires("this.http.get", &[t()], "(url)"), None);
}

#[test]
fn angular_ecosystem_ssr_http_ngrx_analog() {
    // `@angular/common/http` server-side `httpClient` SSRF vs fixed-origin exemption.
    assert_eq!(fires("httpClient.get", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(fires("httpClient.post", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(
        fires("httpClient.request", &[t()], "(url)"),
        Some("CWE-918")
    );
    assert_eq!(
        fires(
            "httpClient.get",
            &[t()],
            "(`https://api.example.com/u/${id}`)"
        ),
        None
    );
    // Same-origin relative paths are NOT SSRF, while protocol-relative `//${host}` IS SSRF.
    assert_eq!(
        fires("httpClient.get", &[t()], "('/api/users/' + id)"),
        None
    );
    assert_eq!(fires("fetch", &[t()], "(`/api/items/${id}`)"), None);
    assert_eq!(
        fires("fetch", &[t()], "(`//${host}/evil`)"),
        Some("CWE-918")
    );
    // `@angular/ssr` `CommonEngine.render`: tainted `document` (XSS) / `documentFilePath` (Path).
    assert_eq!(
        fires(
            "commonEngine.render",
            &[t()],
            "({ bootstrap, document: taintedHtml })"
        ),
        Some("CWE-79")
    );
    assert_eq!(
        fires(
            "commonEngine.render",
            &[t()],
            "({ bootstrap, documentFilePath: filePath })"
        ),
        Some("CWE-22")
    );
    assert_eq!(
        fires(
            "commonEngine.render",
            &[s("index.html")],
            "({ bootstrap, documentFilePath: '/app/index.html' })"
        ),
        None
    );
    // NgRx `@ngrx/router-store` URL selectors vs ordinary store selectors.
    for f in [
        "selectQueryParam",
        "selectQueryParams",
        "selectRouteParam",
        "selectRouteParams",
        "selectUrl",
        "selectFragment",
    ] {
        assert!(src_call(f), "{f}");
    }
    assert!(!src_call("selectCurrentUser"));
    // AnalogJS / Angular route parameter injectors + h3 handlers.
    assert!(src_call("injectParams"));
    assert!(src_call("injectQueryParams"));
    assert!(src_call("getQuery"));
    assert!(is_jsts_source_member("event.context.params.id"));
}

// ---------------- 5. Vue / Nuxt ----------------

#[test]
fn vue_nuxt_sources_and_sinks() {
    assert!(is_jsts_source_member("useRoute().query.q"));
    assert!(is_jsts_source_member("route.params.id"));
    assert!(is_jsts_source_member("this.$route.query.redirect"));
    assert!(is_jsts_source_member("event.context.params.id"));
    assert!(!is_jsts_source_member("router.push"));
    for f in [
        "getQuery",
        "readBody",
        "getRouterParam",
        "getCookie",
        "useRoute",
    ] {
        assert!(src_call(f), "{f}");
    }
    assert!(!src_call("useQuery"));
    assert_eq!(
        fires(
            "sendRedirect",
            &[AbstractValue::Unknown, t()],
            "(event, to)"
        ),
        Some("CWE-601")
    );
    assert_eq!(fires("sendRedirect", &[t(), s("/")], "(event, '/')"), None);
    assert_eq!(
        fires("navigateTo", &[t()], "(to, { external: true })"),
        Some("CWE-601")
    );
    assert_eq!(fires("navigateTo", &[t()], "(to)"), None);
    assert_eq!(
        fires("h", &[s("div"), t()], "('div', { innerHTML: html })"),
        Some("CWE-79")
    );
    assert_eq!(fires("$fetch", &[t()], "(target)"), Some("CWE-918"));
}

// ---------------- 6. Svelte / SvelteKit ----------------

#[test]
fn sveltekit_sources_and_sinks() {
    assert!(src_call("url.searchParams.get"));
    assert!(src_call("event.url.searchParams.get"));
    assert!(src_call("request.formData"));
    assert!(src_call("event.request.formData"));
    assert!(src_call("cookies.get"));
    assert!(is_jsts_source_member("event.params.slug"));
    assert!(is_jsts_source_member("$page.url.pathname"));
    assert!(is_jsts_source_param("{ params }"));
    assert!(!is_jsts_source_param("{ params, locals }"));
    assert_eq!(
        jsts_source_destructured_bindings("{ params, locals, url }: RequestEvent"),
        vec!["params".to_owned(), "url".to_owned()]
    );
    assert_eq!(
        jsts_source_destructured_bindings("{ params: { slug }, request: req }"),
        vec!["slug".to_owned(), "req".to_owned()]
    );
    assert!(jsts_source_destructured_bindings("{ url, method }").is_empty());
    assert!(!is_jsts_source_param("{ url }"));
    assert_eq!(
        fires("redirect", &[n(302), t()], "(302, next)"),
        Some("CWE-601")
    );
    assert_eq!(
        fires("redirect", &[n(303), s("/login")], "(303, '/login')"),
        None
    );
    assert_eq!(
        fires("redirect", &[t(), s("/x")], "(302, '/x')"),
        Some("CWE-601")
    );
}

// ---------------- 7. NestJS ----------------

#[test]
fn nestjs_params_and_sinks() {
    for p in [
        "@Query('q') q: string",
        "@Query() query: SearchDto",
        "@Param('id') id: string",
        "@Body() dto: CreateUserDto",
        "@Headers('x-api') h: string",
        "@Cookies('sid') sid: string",
        "@MessageBody() body: any",
        "@Args('id') id: string",
    ] {
        assert!(is_jsts_source_param(p), "{p}");
    }
    assert!(!is_jsts_source_param(
        "@Param('id', ParseIntPipe) id: number"
    ));
    assert!(!is_jsts_source_param(
        "@Query('page', new ParseIntPipe()) page: number"
    ));
    assert!(!is_jsts_source_param("@Req() req: Request"));
    assert!(!is_jsts_source_param("@Inject(CONFIG) cfg: Config"));
    assert!(!is_jsts_source_param(
        "private readonly users: UsersService"
    ));
    assert_eq!(fires("res.send", &[t()], "(html)"), Some("CWE-79"));
    assert_eq!(fires("res.redirect", &[t()], "(u)"), Some("CWE-601"));
    assert_eq!(
        fires("this.httpService.get", &[t()], "(url)"),
        Some("CWE-918")
    );
    assert_eq!(
        fires(
            "this.usersRepository.query",
            &[t()],
            "(`SELECT * FROM u WHERE id = ${id}`)"
        ),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "this.usersRepository.query",
            &[s("SELECT * FROM u WHERE id = $1"), t()],
            "('SELECT * FROM u WHERE id = $1', [id])"
        ),
        None
    );
    assert_eq!(
        fires(
            "this.repo.createQueryBuilder('u').where",
            &[t()],
            "(`u.name = '${name}'`)"
        ),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "this.repo.createQueryBuilder('u').where",
            &[s("u.name = :name"), t()],
            "('u.name = :name', { name })"
        ),
        None
    );
    assert_eq!(fires("qb.andWhere", &[t()], "(cond)"), Some("CWE-89"));
}

// ---------------- 8. Fastify ----------------

#[test]
fn fastify_sources_and_sinks() {
    for m in [
        "request.query.q",
        "request.body.x",
        "request.params.id",
        "request.headers.host",
    ] {
        assert!(is_jsts_source_member(m), "{m}");
    }
    assert_eq!(fires("reply.redirect", &[t()], "(url)"), Some("CWE-601"));
    assert_eq!(
        fires("reply.redirect", &[n(302), t()], "(302, url)"),
        Some("CWE-601")
    );
    assert_eq!(
        fires("reply.code(302).redirect", &[s("/home")], "('/home')"),
        None
    );
    // Strings default to text/plain and objects to JSON: only HTML-typed replies are XSS.
    assert_eq!(fires("reply.send", &[t()], "(body)"), None);
    assert_eq!(
        fires("reply.type('text/html').send", &[t()], "(html)"),
        Some("CWE-79")
    );
    assert_eq!(
        fires(
            "reply.header('Content-Type', 'text/html').send",
            &[t()],
            "(html)"
        ),
        Some("CWE-79")
    );
    // `@fastify/static` refuses names that leave its folder.
    assert_eq!(fires("reply.sendFile", &[t()], "(name)"), None);
    assert_eq!(
        fires("reply.sendFile", &[t(), s("/srv")], "(name, dir)"),
        None
    );
    assert_eq!(
        fires("reply.sendFile", &[s("a.txt"), t()], "('a.txt', dir)"),
        Some("CWE-22")
    );
    assert_eq!(fires("reply.raw.end", &[t()], "(x)"), Some("CWE-79"));
}

// ---------------- 9. Koa ----------------

#[test]
fn koa_sources_and_sinks() {
    for m in [
        "ctx.query.q",
        "ctx.params.id",
        "ctx.request.body.name",
        "ctx.headers.referer",
    ] {
        assert!(is_jsts_source_member(m), "{m}");
    }
    assert!(!is_jsts_source_member("ctx.state.user"));
    assert!(src_call("ctx.get"));
    assert!(src_call("ctx.request.get"));
    assert!(src_call("ctx.cookies.get"));
    assert_eq!(fires("ctx.redirect", &[t()], "(url)"), Some("CWE-601"));
    assert_eq!(
        fires("ctx.set", &[s("Location"), t()], "('Location', u)"),
        Some("CWE-601")
    );
    assert_eq!(
        match_jsts_assignment_sink("ctx.body", "`<p>${q}</p>`").map(|h| h.cwe),
        Some("CWE-79")
    );
    // Koa serves plain-text strings as `text/plain`, NOT `text/html`.
    assert!(match_jsts_assignment_sink("ctx.body", "`Hi ${q}`").is_none());
    assert!(match_jsts_assignment_sink("ctx.body", "plainText").is_none());
    assert!(match_jsts_assignment_sink("ctx.body", "{ q: ctx.query.q }").is_none());
}

// ---------------- 10. Hono / Hapi / Remix ----------------

#[test]
fn hono_hapi_sources_and_sinks() {
    for f in [
        "c.req.query",
        "c.req.param",
        "c.req.header",
        "c.req.valid",
        "c.req.json",
        "c.req.parseBody",
    ] {
        assert!(src_call(f), "{f}");
    }
    assert!(!src_call("c.get"));
    assert_eq!(fires("c.html", &[t()], "(page)"), Some("CWE-79"));
    assert_eq!(fires("c.html", &[t()], "(html`<p>${q}</p>`)"), None);
    assert_eq!(fires("c.html", &[t()], "(<Page q={q} />)"), None);
    assert_eq!(fires("c.json", &[t()], "({ q })"), None);
    assert_eq!(fires("c.text", &[t()], "(q)"), None);
    assert_eq!(fires("c.redirect", &[t()], "(to)"), Some("CWE-601"));
    assert_eq!(
        fires("c.redirect", &[t(), n(301)], "(to, 301)"),
        Some("CWE-601")
    );
    // Hapi
    assert!(is_jsts_source_member("request.payload.name"));
    assert!(is_jsts_source_member("request.state.session"));
    assert_eq!(fires("h.redirect", &[t()], "(to)"), Some("CWE-601"));
    assert_eq!(fires("h.response", &[t()], "(msg)"), Some("CWE-79"));
    assert_eq!(fires("h.response", &[t()], "({ msg })"), None);
    // Remix
    assert!(is_jsts_source_param(
        "{ request, params }: LoaderFunctionArgs"
    ));
    assert_eq!(
        fires("redirect", &[t(), n(302)], "(to, 302)"),
        Some("CWE-601")
    );
}

// ---------------- 11. ORMs / SQL / Mongo ----------------

#[test]
fn orm_sql_sinks_only_check_sql_text() {
    assert_eq!(
        fires("prisma.$queryRawUnsafe", &[t()], "(sql)"),
        Some("CWE-89")
    );
    assert_eq!(
        fires("prisma.$executeRawUnsafe", &[t(), t()], "(sql, id)"),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "prisma.$queryRawUnsafe",
            &[s("SELECT * FROM u WHERE id = $1"), t()],
            "('SELECT * FROM u WHERE id = $1', id)"
        ),
        None
    );
    // Tagged templates are parameterized: NEVER flag `$queryRaw`.
    assert_eq!(fires("prisma.$queryRaw", &[t()], ""), None);
    assert_eq!(fires("prisma.$executeRaw", &[t()], ""), None);
    assert_eq!(fires("Prisma.raw", &[t()], "(frag)"), Some("CWE-89"));
    assert_eq!(fires("sequelize.query", &[t()], "(sql)"), Some("CWE-89"));
    assert_eq!(
        fires(
            "sequelize.query",
            &[s("SELECT * FROM u WHERE id = :id"), t()],
            "('SELECT * FROM u WHERE id = :id', { replacements: { id } })"
        ),
        None
    );
    assert_eq!(fires("Sequelize.literal", &[t()], "(x)"), Some("CWE-89"));
    assert_eq!(fires("knex.raw", &[t()], "(sql)"), Some("CWE-89"));
    assert_eq!(
        fires("knex.raw", &[s("select ?"), t()], "('select ?', [id])"),
        None
    );
    assert_eq!(
        fires("knex('u').whereRaw", &[t()], "(cond)"),
        Some("CWE-89")
    );
    assert_eq!(fires("pool.query", &[t()], "(sql)"), Some("CWE-89"));
    assert_eq!(
        fires("pool.query", &[s("SELECT $1"), t()], "('SELECT $1', [id])"),
        None
    );
    assert_eq!(fires("connection.query", &[t()], "(sql)"), Some("CWE-89"));
    assert_eq!(fires("connection.execute", &[t()], "(sql)"), Some("CWE-89"));
    assert_eq!(fires("db.query", &[t()], "(sql)"), Some("CWE-89"));
    assert_eq!(fires("manager.query", &[t()], "(sql)"), Some("CWE-89"));
    assert_eq!(fires("db.prepare", &[t()], "(sql)"), Some("CWE-89"));
    assert_eq!(fires("db.exec", &[t()], "(sql)"), Some("CWE-89"));
    assert_eq!(fires("sql.unsafe", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(fires("db.any", &[t()], "(q)"), Some("CWE-89"));
    let runner = ["queryRunner.query", "jobRunner.run", "queryClient.query"];
    let found = runner.map(|callee| fires(callee, &[t()], "(x)"));
    assert_eq!(found, [Some("CWE-89"), None, None]);
    // Drizzle / postgres.js tagged templates and config objects are never flagged.
    assert_eq!(
        fires(
            "db.execute",
            &[t()],
            "(sql`select * from u where id = ${id}`)"
        ),
        None
    );
    assert_eq!(
        fires(
            "client.query",
            &[t()],
            "({ text: 'SELECT $1', values: [id] })"
        ),
        None
    );
    assert_eq!(fires("Promise.all", &[t()], "(ps)"), None);
    assert_eq!(fires("String.raw", &[t()], ""), None);
    assert_eq!(fires("cache.query", &[t()], "(k)"), None);
    // Mongo / Mongoose $where
    assert_eq!(
        fires(
            "User.find",
            &[t()],
            "({ $where: `this.name == '${name}'` })"
        ),
        Some("CWE-943")
    );
    assert_eq!(fires("User.find().$where", &[t()], "(js)"), Some("CWE-943"));
    assert_eq!(fires("User.find", &[t()], "({ name })"), None);
}

// ---------------- 12. Node.js core ----------------

#[test]
fn node_core_command_and_code() {
    assert_eq!(fires("child_process.exec", &[t()], "(cmd)"), Some("CWE-78"));
    assert_eq!(fires("exec", &[t()], "(cmd)"), Some("CWE-78"));
    assert_eq!(fires("cp.execSync", &[t()], "(cmd)"), Some("CWE-78"));
    assert_eq!(
        fires("child_process.spawnSync", &[t()], "(bin, ['-a'])"),
        Some("CWE-78")
    );
    // An argument list handed to a fixed program without a shell is not command injection.
    assert_eq!(fires("spawn", &[s("ls"), t()], "('ls', [dir])"), None);
    assert_eq!(
        fires(
            "cp.execFile",
            &[s("ls"), t()],
            "('ls', [d], { shell: false })"
        ),
        None
    );
    for raw in [
        "('ls', [dir], { shell: true })",
        "('ls', [dir], { shell: '/bin/sh' })",
        "('ls', [dir], options)",
    ] {
        assert_eq!(
            fires("spawn", &[s("ls"), t(), t()], raw),
            Some("CWE-78"),
            "{raw}"
        );
    }
    // Programs that run other programs named in their arguments.
    assert_eq!(
        fires("spawn", &[s("/usr/bin/git"), t()], "('/usr/bin/git', args)"),
        Some("CWE-78")
    );
    assert_eq!(
        fires("spawnSync", &[s("sh"), t()], "('sh', ['-c', req.query.c])"),
        Some("CWE-78")
    );
    assert_eq!(
        fires("execFile", &[s("sh"), t()], "('sh', ['-c', req.query.c])"),
        Some("CWE-78")
    );
    assert_eq!(
        fires("execa", &[s("sh"), t()], "('sh', ['-c', req.query.c])"),
        Some("CWE-78")
    );
    assert_eq!(
        fires(
            "spawn",
            &[s("sh"), t()],
            "('sh', ['-c', x], { shell: true })"
        ),
        Some("CWE-78")
    );
    // ssh2 `conn.exec(cmd, cb)` is CWE-78 (Command Injection), NEVER CWE-89 (SQLi)!
    assert_eq!(fires("conn.exec", &[t()], "(cmd, cb)"), Some("CWE-78"));
    assert_eq!(fires("sshClient.exec", &[t()], "(cmd, cb)"), Some("CWE-78"));
    assert_eq!(
        fires("require('child_process').exec", &[t()], "(cmd)"),
        Some("CWE-78")
    );
    assert_eq!(fires("shell.exec", &[t()], "(cmd)"), Some("CWE-78"));
    // RegExp.exec is NEVER command execution.
    assert_eq!(fires("/^\\d+$/.exec", &[t()], "(input)"), None);
    assert_eq!(fires("pattern.exec", &[t()], "(input)"), None);
    assert_eq!(fires("re.exec", &[t()], "(input)"), None);
    assert_eq!(fires("new RegExp(p).exec", &[t()], "(input)"), None);
    assert_eq!(fires("eval", &[t()], "(code)"), Some("CWE-94"));
    assert_eq!(
        fires("Function", &[s("a"), t()], "('a', body)"),
        Some("CWE-94")
    );
    assert_eq!(
        fires("vm.runInContext", &[t()], "(code, ctx)"),
        Some("CWE-94")
    );
    assert_eq!(
        fires("vm.runInNewContext", &[t()], "(code)"),
        Some("CWE-94")
    );
    assert_eq!(
        fires("vm.runInThisContext", &[t()], "(code)"),
        Some("CWE-94")
    );
    assert_eq!(
        fires("setTimeout", &[t()], "('run(' + q + ')', 10)"),
        Some("CWE-94")
    );
    assert_eq!(fires("setTimeout", &[t()], "(code, 10)"), None);
    assert_eq!(
        fires("setTimeout", &[t()], "(this.tick.bind(this, id), 50)"),
        None
    );
    assert_eq!(fires("setTimeout", &[t()], "(() => run(q), 10)"), None);
    assert_eq!(fires("require", &[s("fs")], "('fs')"), None);
    assert_eq!(fires("require", &[t()], "(mod)"), Some("CWE-94"));
}

#[test]
fn node_core_fs_crypto_ssrf() {
    for f in [
        "fs.readFile",
        "fs.readFileSync",
        "fs.promises.readFile",
        "fsp.writeFile",
        "fs.createReadStream",
        "fs.unlinkSync",
        "readFile",
        "fse.outputFile",
    ] {
        assert_eq!(fires(f, &[t()], "(p)"), Some("CWE-22"), "{f}");
    }
    assert_eq!(
        fires("fs.writeFileSync", &[s("/tmp/a"), t()], "('/tmp/a', data)"),
        None
    );
    assert_eq!(
        fires("fs.rename", &[s("/a"), t()], "('/a', dst)"),
        Some("CWE-22")
    );
    assert_eq!(fires("cache.open", &[t()], "(p)"), None);
    assert_eq!(
        fires("crypto.createHash", &[s("md5")], "('md5')"),
        Some("CWE-328")
    );
    assert_eq!(
        fires("crypto.createHash", &[s("sha1")], "('sha1')"),
        Some("CWE-328")
    );
    assert_eq!(
        fires("crypto.createHash", &[s("sha256")], "('sha256')"),
        None
    );
    assert_eq!(fires("crypto.createHash", &[t()], "(alg)"), None);
    assert_eq!(
        fires(
            "crypto.createCipheriv",
            &[s("des-ede3-cbc")],
            "('des-ede3-cbc', k, iv)"
        ),
        Some("CWE-327")
    );
    assert_eq!(
        fires(
            "crypto.createCipheriv",
            &[s("aes-256-gcm")],
            "('aes-256-gcm', k, iv)"
        ),
        None
    );
    for f in [
        "fetch",
        "axios.get",
        "axios.post",
        "axios",
        "got",
        "got.get",
        "http.get",
        "https.get",
        "request",
        "https.request",
    ] {
        assert_eq!(fires(f, &[t()], "(url)"), Some("CWE-918"), "{f}");
    }
    assert_eq!(
        fires(
            "axios.post",
            &[s("https://api"), t()],
            "('https://api', req.body)"
        ),
        None
    );
    assert_eq!(
        fires("axios", &[t()], "({ url: CONST, data: req.body })"),
        None
    );
    // Fixed-origin URLs with path suffix interpolation are NOT SSRF FPs, while dynamic
    // hosts remain SSRF!
    assert_eq!(
        fires("fetch", &[t()], "(\"https://api.x/users/\" + id)"),
        None
    );
    assert_eq!(
        fires("axios.get", &[t()], "(`https://api.x/users/${id}`)"),
        None
    );
    assert_eq!(
        fires("fetch", &[t()], "(\"https://\" + req.query.host + \"/a\")"),
        Some("CWE-918")
    );
    assert_eq!(
        fires("fetch", &[t()], "(`https://${host}/a`)"),
        Some("CWE-918")
    );
    assert_eq!(
        fires("fetch", &[t()], "(`https://api.x${suffix}`)"),
        Some("CWE-918")
    );
    // `.length` / `.byteLength` are never source members (`"LIMIT " + req.body.items.length`).
    assert!(!is_jsts_source_member("req.body.items.length"));
    assert!(!is_jsts_source_member("req.query.q.byteLength"));
    assert!(is_jsts_path_normalizer("path.resolve"));
    assert!(is_jsts_path_normalizer("path.normalize"));
    assert!(is_jsts_path_normalizer("fs.realpathSync"));
    assert!(!is_jsts_path_normalizer("path.join"));
    assert_eq!(san("path.resolve"), None);
    assert_eq!(san("path.normalize"), None);
    assert_eq!(san("path.join"), None);
}

#[test]
fn process_env_and_argv_are_never_sources() {
    for m in [
        "process.env.DATABASE_URL",
        "process.env['HOME']",
        "process.argv[2]",
        "process.argv",
    ] {
        assert!(!is_jsts_source_member(m), "{m}");
    }
    assert!(!src_call("process.env.get"));
    assert!(!src_call("process.cwd"));
    assert!(!is_jsts_source_param("{ params = process.env.X }"));
}

// ---------------- 13. Template engines ----------------

#[test]
fn template_engine_source_injection_only() {
    assert_eq!(fires("ejs.render", &[t()], "(tpl, data)"), Some("CWE-94"));
    assert_eq!(
        fires(
            "ejs.render",
            &[s("<p><%= q %></p>"), t()],
            "('<p><%= q %></p>', { q })"
        ),
        None
    );
    assert_eq!(fires("pug.render", &[t()], "(tpl)"), Some("CWE-94"));
    assert_eq!(fires("pug.compile", &[t()], "(tpl)"), Some("CWE-94"));
    assert_eq!(fires("Handlebars.compile", &[t()], "(tpl)"), Some("CWE-94"));
    assert_eq!(
        fires("nunjucks.renderString", &[t()], "(tpl, ctx)"),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "nunjucks.renderString",
            &[s("{{ q }}"), t()],
            "('{{ q }}', { q })"
        ),
        None
    );
    assert_eq!(fires("_.template", &[t()], "(tpl)"), Some("CWE-94"));
    assert_eq!(
        fires("new Handlebars.SafeString", &[t()], "(html)"),
        Some("CWE-79")
    );
    assert_eq!(
        fires("Handlebars.SafeString", &[t()], "(html)"),
        Some("CWE-79")
    );
    assert_eq!(
        fires("Mustache.render", &[t()], "(tpl, view)"),
        Some("CWE-79")
    );
    assert_eq!(
        fires("Mustache.render", &[s("{{q}}"), t()], "('{{q}}', view)"),
        None
    );
    assert_eq!(fires("ejs.renderFile", &[t()], "(p)"), Some("CWE-22"));
}

// ---------------- 14. Sanitizers (CWE-typed isolation) ----------------

#[test]
fn sanitizers_are_cwe_typed() {
    // Qualified known-library sanitizers work without needing bare-name import lookup.
    for f in [
        "DOMPurify.sanitize",
        "purify.sanitize",
        "he.encode",
        "he.escape",
        "validator.escape",
        "_.escape",
        "Handlebars.escapeExpression",
        "escapeGoat.htmlEscape",
    ] {
        assert_eq!(san(f), Some(CWE_MASK_XSS), "{f}");
    }
    // Bare sanitizer names MUST NOT match without a matching library import!
    for bare in [
        "sanitize",
        "sanitizeHtml",
        "escapeHtml",
        "htmlEscape",
        "insane",
        "serialize",
        "xss",
        "filterXSS",
        "escapeId",
        "escapeLiteral",
        "shellEscape",
        "shellQuote",
        "escapeShellArg",
        "sanitizeFilename",
    ] {
        assert_eq!(san(bare), None, "bare `{bare}` without import must be None");
    }
    // With matching library imports, bare sanitizer names match their exact CWE mask.
    assert_eq!(
        san_with("sanitize", &["isomorphic-dompurify"]),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        san_with("sanitizeHtml", &["sanitize-html"]),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(san_with("escapeHtml", &["escape-html"]), Some(CWE_MASK_XSS));
    assert_eq!(san_with("htmlEscape", &["escape-goat"]), Some(CWE_MASK_XSS));
    assert_eq!(san_with("insane", &["insane"]), Some(CWE_MASK_XSS));
    assert_eq!(
        san_with("serialize", &["serialize-javascript"]),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(san_with("xss", &["xss"]), Some(CWE_MASK_XSS));
    assert_eq!(san_with("filterXSS", &["xss"]), Some(CWE_MASK_XSS));
    assert_eq!(san_with("escapeId", &["sqlstring"]), Some(CWE_MASK_SQLI));
    assert_eq!(san_with("escapeLiteral", &["pg"]), Some(CWE_MASK_SQLI));
    assert_eq!(
        san_with("format.literal", &["pg-format"]),
        Some(CWE_MASK_SQLI)
    );
    assert_eq!(
        san_with("shellEscape", &["shell-escape"]),
        Some(CWE_MASK_CMDI)
    );
    assert_eq!(
        san_with("shellQuote", &["shell-quote"]),
        Some(CWE_MASK_CMDI)
    );
    assert_eq!(
        san_with("escapeShellArg", &["shescape"]),
        Some(CWE_MASK_CMDI)
    );
    assert_eq!(
        san_with("sanitizeFilename", &["sanitize-filename"]),
        Some(CWE_MASK_PATH)
    );
    assert_eq!(
        san_with("sanitize", &["sanitize-filename"]),
        Some(CWE_MASK_PATH)
    );
    assert_eq!(san("shellQuote.quote"), Some(CWE_MASK_CMDI));
    assert_eq!(san("connection.escapeId"), Some(CWE_MASK_SQLI));
    assert_eq!(san("client.escapeLiteral"), Some(CWE_MASK_SQLI));
    assert_eq!(san("pgFormat.ident"), Some(CWE_MASK_SQLI));
    assert_eq!(san("ldapEscape.filter"), Some(CWE_MASK_LDAPI));
    assert_eq!(san("encodeURIComponent"), Some(CWE_MASK_CRLF));

    // Removed unsound sanitizers:
    // - `basename`/`path.basename` returns `".."` for `".."` -> NOT a PATH sanitizer!
    assert_eq!(san("path.basename"), None);
    assert_eq!(san("basename"), None);
    // - mysqljs `conn.escape(obj)` object-bypass -> NOT a SQLI sanitizer!
    assert_eq!(san("mysql.escape"), None);
    assert_eq!(san("conn.escape"), None);
    // - `ldapEscape.dn` does not escape `*()` -> NOT an LDAP-filter sanitizer!
    assert_eq!(san("ldapEscape.dn"), None);

    // Unrelated / generic names are never sanitizers.
    assert_eq!(san("escape"), None);
    assert_eq!(san("obj.sanitize"), None);
    assert_eq!(san("myHelper.escapeHtml"), None);
    assert_eq!(san("JSON.stringify"), None);
    assert_eq!(san("url.parse"), None);
    assert_eq!(san("String"), None);

    // An HTML escaper never refutes SQLi / CMDi / Path / Redirect / LDAP / SSRF / NoSQL sinks.
    let html_escaped = AbstractValue::Sanitized(san_with("escapeHtml", &["escape-html"]).unwrap());
    assert_eq!(
        fires("res.send", std::slice::from_ref(&html_escaped), "(x)"),
        None
    );
    assert_eq!(
        fires("pool.query", std::slice::from_ref(&html_escaped), "(x)"),
        Some("CWE-89")
    );
    assert_eq!(
        fires("exec", std::slice::from_ref(&html_escaped), "(x)"),
        Some("CWE-78")
    );
    assert_eq!(
        fires("fs.readFile", std::slice::from_ref(&html_escaped), "(x)"),
        Some("CWE-22")
    );
    assert_eq!(
        fires("res.redirect", std::slice::from_ref(&html_escaped), "(x)"),
        Some("CWE-601")
    );
    assert_eq!(
        fires(
            "ldapClient.search",
            &[s("dc=example"), html_escaped.clone()],
            "('dc=example', { filter: x })"
        ),
        Some("CWE-90")
    );
    // `ldapEscape.filter` refutes LDAPi (CWE-90) but NEVER SQLi or XSS.
    let ldap_safe = AbstractValue::Sanitized(san("ldapEscape.filter").unwrap());
    assert_eq!(
        fires(
            "ldapClient.search",
            &[s("dc=example"), ldap_safe.clone()],
            "('dc=example', { filter: x })"
        ),
        None
    );
    assert_eq!(
        fires("db.query", std::slice::from_ref(&ldap_safe), "(x)"),
        Some("CWE-89")
    );
    // A path sanitizer never refutes XSS, and shell quoting never refutes SQLi.
    let safe_name =
        AbstractValue::Sanitized(san_with("sanitizeFilename", &["sanitize-filename"]).unwrap());
    assert_eq!(
        fires("fs.readFile", std::slice::from_ref(&safe_name), "(x)"),
        None
    );
    assert_eq!(
        fires("res.send", std::slice::from_ref(&safe_name), "(x)"),
        Some("CWE-79")
    );
    let quoted = AbstractValue::Sanitized(san_with("shellEscape", &["shell-escape"]).unwrap());
    assert_eq!(fires("exec", std::slice::from_ref(&quoted), "(x)"), None);
    assert_eq!(
        fires("db.query", std::slice::from_ref(&quoted), "(x)"),
        Some("CWE-89")
    );
    // Nothing sanitizes SSRF / NoSQL (mask 0).
    assert_eq!(
        fires("fetch", std::slice::from_ref(&html_escaped), "(x)"),
        Some("CWE-918")
    );
    assert_eq!(
        fires("session.run", std::slice::from_ref(&html_escaped), "(x)"),
        Some("CWE-943")
    );
}

// ---------------- 15. DB / ORM / NoSQL Expansion ----------------

#[test]
fn db_orm_nosql_expansion() {
    // Drizzle / Kysely: `sql.raw` is raw, the `sql` tagged template and `selectFrom` are safe.
    assert_eq!(fires("sql.raw", &[t()], "(col)"), Some("CWE-89"));
    assert_eq!(fires("db.execute", &[t()], "(sql`select ${id}`)"), None);
    assert_eq!(
        fires(
            "db.selectFrom('users').where",
            &[s("id"), s("="), t()],
            "('id', '=', id)"
        ),
        None
    );
    // Slonik: `sql.unsafe` is SQLi, `sql.type` tagged template is safe.
    assert_eq!(fires("sql.unsafe", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(
        fires("pool.query", &[t()], "(sql.type(User)`SELECT ${id}`)"),
        None
    );
    // MikroORM / Objection / Bookshelf / Lucid / Sails-Waterline.
    assert_eq!(fires("em.execute", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(
        fires("em.getConnection().execute", &[t()], "(q)"),
        Some("CWE-89")
    );
    assert_eq!(fires("qb.raw", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(fires("Person.knex().raw", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(
        fires("Person.query().whereRaw", &[t()], "(q)"),
        Some("CWE-89")
    );
    assert_eq!(
        fires("User.query", &[s("whereRaw"), t()], "('whereRaw', q)"),
        Some("CWE-89")
    );
    assert_eq!(
        fires("User.query", &[s("where"), t()], "('where', 'id', id)"),
        None
    );
    assert_eq!(fires("db.rawQuery", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(
        fires(
            "Database.rawQuery",
            &[s("select ?"), t()],
            "('select ?', [id])"
        ),
        None
    );
    assert_eq!(
        fires("sails.getDatastore().sendNativeQuery", &[t()], "(q)"),
        Some("CWE-89")
    );
    // mssql / tedious / oracledb / cassandra-driver / better-sqlite3 / sqlite3 / duckdb / clickhouse / bun:sqlite / D1.
    assert_eq!(fires("pool.request().query", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(
        fires("new sql.Request().batch", &[t()], "(q)"),
        Some("CWE-89")
    );
    assert_eq!(fires("connection.execSql", &[t()], "(req)"), Some("CWE-89"));
    assert_eq!(
        fires(
            "connection.execute",
            &[s("select :id"), t()],
            "('select :id', { id })"
        ),
        None
    );
    assert_eq!(
        fires("cassandraClient.execute", &[t()], "(cql)"),
        Some("CWE-89")
    );
    assert_eq!(fires("db.all", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(fires("db.get", &[t()], "(q)"), Some("CWE-89"));
    for key in ["(key)", "(sessionId)"] {
        assert_eq!(fires("db.get", &[t()], key), None, "{key}");
    }
    let script = [s("worker.js"), t()];
    let raw = "('worker.js', [x])";
    assert_eq!(fires("child_process.fork", &script, raw), None);
    let raw = "('worker.js', [x], { execPath: x })";
    assert_eq!(fires("child_process.fork", &script, raw), Some("CWE-78"));
    assert_eq!(fires("child_process.fork", &[t()], "(x)"), Some("CWE-78"));
    assert_eq!(
        fires(
            "db.get",
            &[s("SELECT * FROM u WHERE id = ?"), t()],
            "('SELECT * FROM u WHERE id = ?', [id])"
        ),
        None
    );
    assert_eq!(fires("duckdb.all", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(fires("duckdb.run", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(fires("clickhouse.query", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(fires("clickhouse.command", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(
        fires("new Database('a.db').query", &[t()], "(q)"),
        Some("CWE-89")
    );
    assert_eq!(fires("env.DB.exec", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(fires("env.D1.prepare", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(
        fires("this.productRepository.execute", &[t()], "(q)"),
        Some("CWE-89")
    );
    // Non-SQL clients are never SQL sinks.
    for f in [
        "apolloClient.query",
        "graphqlClient.query",
        "redisClient.multi",
        "mongoClient.db",
        "httpClient.query",
        "s3Client.execute",
        "opensearchClient.query",
    ] {
        assert_eq!(fires(f, &[t()], "(x)"), None, "{f}");
    }
    // Mongo: `$where`/`$function`/`$accumulator` query filters and raw request objects are CWE-943 (mask 0);
    // `mapReduce` is server-side JS code execution (CWE-94).
    let where_hit =
        match_jsts_sink("User.find", "find", &[t()], "User.find({ $where: filter })").unwrap();
    assert_eq!(where_hit.cwe, "CWE-943");
    assert_eq!(where_hit.mask, 0);
    assert_eq!(
        fires(
            "collection.aggregate",
            &[t()],
            "([{ $match: { $expr: { $function: f } } }])"
        ),
        Some("CWE-943")
    );
    assert_eq!(
        fires("collection.mapReduce", &[t(), s("r")], "(map, 'r')"),
        Some("CWE-94")
    );
    assert_eq!(fires("User.findOne", &[t()], "(req.body)"), Some("CWE-943"));
    for store in ["db.users", "userModel", "this.usersCollection"] {
        let call = format!("{store}.updateMany");
        assert_eq!(
            fires(&call, &[t()], "(req.body)"),
            Some("CWE-943"),
            "{store}"
        );
    }
    for own in ["service", "this.usersRepository", "store.users"] {
        let call = format!("{own}.updateMany");
        assert_eq!(fires(&call, &[t()], "(req.body.keys)"), None, "{own}");
    }
    assert_eq!(fires("UserService.updateMany", &[t()], "(req.body)"), None);
    assert_eq!(fires("User.findOne", &[t()], "(req.params)"), None);
    assert_eq!(
        fires("User.find", &[t()], "(ctx.request.body)"),
        Some("CWE-943")
    );
    assert_eq!(
        fires("User.findOne", &[t()], "({ email: req.body.email })"),
        None
    );
    // Redis / ioredis: Lua eval (CWE-94) and sendCommand/call (CWE-943) vs safe `get`.
    assert_eq!(
        fires("redis.eval", &[t(), n(0)], "(script, 0)"),
        Some("CWE-94")
    );
    assert_eq!(
        fires("redis.eval", &[s("return 1"), n(0)], "('return 1', 0)"),
        None
    );
    assert_eq!(
        fires("redis.sendCommand", &[t()], "(cmdArgs)"),
        Some("CWE-943")
    );
    assert_eq!(fires("ioredis.call", &[t()], "(cmd)"), Some("CWE-943"));
    assert_eq!(fires("redis.get", &[t()], "(key)"), None);
    // Elasticsearch / OpenSearch search injection vs safe structured query.
    assert_eq!(
        fires(
            "elasticClient.search",
            &[t()],
            "({ index: 'u', body: { script: painless } })"
        ),
        Some("CWE-943")
    );
    assert_eq!(
        fires(
            "opensearchClient.search",
            &[t()],
            "({ index: 'u', q: query })"
        ),
        Some("CWE-943")
    );
    assert_eq!(
        fires(
            "elasticClient.search",
            &[t()],
            "({ index: 'u', query: { term: { id } } })"
        ),
        None
    );
    // Neo4j Cypher & Couchbase N1QL: raw query is CWE-943, parameterized query is safe.
    assert_eq!(fires("session.run", &[t()], "(cypher)"), Some("CWE-943"));
    assert_eq!(
        fires(
            "neo4jSession.run",
            &[s("MATCH (n) WHERE n.id = $id RETURN n"), t()],
            "('MATCH (n) WHERE n.id = $id RETURN n', { id })"
        ),
        None
    );
    assert_eq!(fires("cluster.query", &[t()], "(n1ql)"), Some("CWE-943"));
    assert_eq!(
        fires(
            "scope.query",
            &[s("SELECT * FROM b WHERE id = $1"), t()],
            "('SELECT * FROM b WHERE id = $1', { parameters: [id] })"
        ),
        None
    );
}

// ---------------- 16. Web / Meta / Edge / RPC Expansion ----------------

#[test]
fn meta_framework_expansion() {
    // Astro
    assert!(is_jsts_source_member("Astro.params.slug"));
    assert!(is_jsts_source_member("Astro.url.pathname"));
    assert!(src_call("Astro.url.searchParams.get"));
    assert!(src_call("Astro.cookies.get"));
    assert!(src_call("Astro.request.formData"));
    assert_eq!(fires("Astro.redirect", &[t()], "(next)"), Some("CWE-601"));
    // SolidStart / Solid Router
    assert!(is_jsts_source_member("searchParams.q"));
    assert!(src_call("useParams"));
    // Qwik City
    assert!(src_call("requestEvent.query.get"));
    assert!(src_call("requestEvent.cookie.get"));
    assert!(is_jsts_source_member("requestEvent.params.id"));
    assert!(is_jsts_source_member("useLocation().url.searchParams"));
    assert_eq!(
        fires("requestEvent.redirect", &[n(302), t()], "(302, to)"),
        Some("CWE-601")
    );
    assert_eq!(
        fires("requestEvent.html", &[n(200), t()], "(200, page)"),
        Some("CWE-79")
    );
    assert_eq!(
        fires("requestEvent.json", &[n(200), t()], "(200, data)"),
        None
    );
    // Elysia
    assert!(is_jsts_source_param("{ query, body }"));
    assert!(is_jsts_source_member("ctx.body.name"));
    assert!(is_jsts_source_member("ctx.cookie.session"));
    assert_eq!(fires("html", &[t()], "(markup)"), Some("CWE-79"));
    assert_eq!(fires("html", &[t()], "(html`<p>${q}</p>`)"), None);
    assert_eq!(
        match_jsts_assignment_sink("set.redirect", "next").map(|h| h.cwe),
        Some("CWE-601")
    );
    // AdonisJS
    for f in [
        "request.input",
        "request.all",
        "request.only",
        "request.qs",
        "request.param",
        "request.header",
        "request.cookie",
        "ctx.request.qs",
        "ctx.request.input",
    ] {
        assert!(src_call(f), "{f}");
    }
    assert_eq!(
        fires("response.redirect().toPath", &[t()], "(to)"),
        Some("CWE-601")
    );
    // It only names the file in a header.
    assert_eq!(fires("response.attachment", &[t()], "(p)"), None);
    assert_eq!(fires("response.download", &[t()], "(p)"), Some("CWE-22"));
    assert_eq!(fires("view.renderRaw", &[t()], "(src)"), Some("CWE-94"));
    assert_eq!(
        fires("view.render", &[s("home"), t()], "('home', { q })"),
        None
    );
    // Sails.js / FeathersJS / Restify / Polka / Micro / TanStack / Gatsby / Socket.IO / ws
    assert!(src_call("req.allParams"));
    assert!(is_jsts_source_member("context.params.query.name"));
    assert!(is_jsts_source_member("context.data.title"));
    assert!(is_jsts_source_member("hook.data.email"));
    assert_eq!(fires("res.sendRaw", &[t()], "(html)"), Some("CWE-79"));
    assert!(is_jsts_source_member("req.pathname"));
    assert!(is_jsts_source_member("req.search"));
    assert_eq!(
        fires(
            "send",
            &[AbstractValue::Unknown, t(), s("text/html")],
            "(event, html, 'text/html')"
        ),
        Some("CWE-79")
    );
    assert_eq!(
        fires(
            "send",
            &[AbstractValue::Unknown, n(200), t()],
            "(res, 200, html, { 'Content-Type': 'text/html' })"
        ),
        Some("CWE-79")
    );
    assert!(src_call("micro.json"));
    assert_eq!(
        fires(
            "micro.send",
            &[AbstractValue::Unknown, n(200), t()],
            "(res, 200, html, 'text/html')"
        ),
        Some("CWE-79")
    );
    assert!(src_call("useSearch"));
    assert!(src_call("Route.useSearch"));
    assert!(is_jsts_source_member("props.location.search"));
    assert!(is_jsts_source_member("socket.handshake.query.token"));
    assert!(is_jsts_source_member("socket.handshake.headers.origin"));
    assert!(is_jsts_source_member("this.connection.httpHeaders.host"));
    assert!(src_call("FlowRouter.getQueryParam"));
    assert_eq!(fires("WebSocket", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(fires("new WebSocket", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(
        fires("WebSocket", &[t()], "(`wss://ws.example.com/room/${id}`)"),
        None
    );
    // LoopBack 4
    assert!(is_jsts_source_param("@param.query.string('q') q: string"));
    assert!(is_jsts_source_param("@requestBody() body: Note"));
    assert!(!is_jsts_source_param("@param.path.number('id') id: number"));
    // tRPC / Apollo / GraphQL Yoga / Mercurius resolvers
    assert!(!is_jsts_source_param("{ input, ctx }"));
    assert!(is_jsts_source_param("{ input }"));
    assert_eq!(
        jsts_source_destructured_bindings("{ input, ctx }"),
        vec!["input".to_owned()]
    );
    assert!(is_jsts_source_member("opts.input.id"));
    assert!(is_jsts_source_member("contextValue.req.headers.auth"));
    assert!(is_jsts_source_member("context.reply.request.query.q"));
    assert!(is_jsts_source_param("args: QueryUserArgs"));
    assert!(is_jsts_source_param("{ id }: MutationDeletePostArgs"));
    assert!(!is_jsts_source_param("args: string[]"));
    assert!(!is_jsts_source_param("ctx: Context"));
    // Meteor / Undici / Got / Superagent / needle / wretch / node-fetch / cross-fetch / bent / phin
    assert_eq!(fires("HTTP.get", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(
        fires("HTTP.call", &[s("GET"), t()], "('GET', url)"),
        Some("CWE-918")
    );
    assert_eq!(
        fires("needle", &[s("get"), t()], "('get', url)"),
        Some("CWE-918")
    );
    assert_eq!(
        fires("needle", &[t(), s("https://x")], "(method, 'https://x')"),
        None
    );
    assert_eq!(fires("undici.request", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(fires("superagent.post", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(fires("superagent.del", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(fires("wretch", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(fires("nodeFetch", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(fires("crossFetch", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(fires("bent", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(
        fires("bent", &[s("GET"), t()], "('GET', url)"),
        Some("CWE-918")
    );
    assert_eq!(fires("phin", &[t()], "(url)"), Some("CWE-918"));
    // Lit / raw-HTML template attributes (Angular `[innerHTML]` is sanitized by Angular).
    assert_eq!(fires("unsafeHTML", &[t()], "(html)"), Some("CWE-79"));
    for a in [
        "dangerouslySetInnerHTML",
        "v-html",
        "set:html",
        "innerHTML",
        ":innerHTML",
    ] {
        assert_eq!(
            match_jsts_html_attr_sink(a).map(|h| h.cwe),
            Some("CWE-79"),
            "{a}"
        );
    }
    assert!(match_jsts_html_attr_sink("[innerHTML]").is_none());
    assert!(match_jsts_html_attr_sink("title").is_none());
}

// ---------------- 17. Runtimes, Headless Browsers, Templates, Crypto, Deser, LDAP ----------------

#[test]
fn runtimes_browsers_templates_crypto_and_misc_expansion() {
    // Deno / Bun / zx / cross-spawn / Cloudflare Workers R2
    assert_eq!(fires("Deno.Command", &[t()], "(cmd)"), Some("CWE-78"));
    assert_eq!(fires("new Deno.Command", &[t()], "(cmd)"), Some("CWE-78"));
    assert_eq!(fires("Deno.readTextFile", &[t()], "(p)"), Some("CWE-22"));
    assert_eq!(fires("Deno.open", &[t()], "(p)"), Some("CWE-22"));
    assert_eq!(fires("Bun.spawn", &[t()], "([cmd])"), Some("CWE-78"));
    assert_eq!(fires("Bun.$", &[t()], "(cmd)"), Some("CWE-78"));
    assert_eq!(fires("Bun.file", &[t()], "(p)"), Some("CWE-22"));
    assert_eq!(
        fires("Bun.write", &[t(), s("ok")], "(p, 'ok')"),
        Some("CWE-22")
    );
    assert_eq!(fires("zx.$", &[t()], "(cmd)"), Some("CWE-78"));
    assert_eq!(fires("crossSpawn", &[t()], "(cmd, args)"), Some("CWE-78"));
    assert_eq!(
        fires("crossSpawn.sync", &[s("sh"), t()], "('sh', ['-c', x])"),
        Some("CWE-78")
    );
    assert_eq!(fires("env.BUCKET.get", &[t()], "(key)"), Some("CWE-22"));
    // Playwright / Puppeteer: goto (SSRF), setContent (XSS), string evaluate (Code) vs safe fn evaluate
    assert_eq!(fires("page.goto", &[t()], "(url)"), Some("CWE-918"));
    assert_eq!(
        fires(
            "page.goto",
            &[t()],
            "(`https://app.example.com/item/${id}`)"
        ),
        None
    );
    assert_eq!(fires("page.setContent", &[t()], "(html)"), Some("CWE-79"));
    assert_eq!(fires("page.evaluate", &[t()], "(expr)"), Some("CWE-94"));
    assert_eq!(
        fires("page.evaluate", &[t()], "((x) => document.title = x, q)"),
        None
    );
    assert_eq!(
        fires("page.evaluateOnNewDocument", &[t()], "(code)"),
        Some("CWE-94")
    );
    assert_eq!(
        fires("page.addInitScript", &[t()], "(code)"),
        Some("CWE-94")
    );
    // vm2 / isolated-vm
    assert_eq!(fires("vm.run", &[t()], "(code)"), Some("CWE-94"));
    assert_eq!(
        fires("isolate.compileScript", &[t()], "(code)"),
        Some("CWE-94")
    );
    // Eta / LiquidJS / Twig / Swig / Marko
    assert_eq!(fires("eta.renderString", &[t()], "(tpl)"), Some("CWE-94"));
    assert_eq!(fires("eta.render", &[t()], "(tplPath)"), Some("CWE-22"));
    assert_eq!(
        fires("eta.render", &[s("./home"), t()], "('./home', { q })"),
        None
    );
    assert_eq!(
        fires("liquid.parseAndRender", &[t()], "(tpl)"),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "liquid.parseAndRender",
            &[s("{{ x }}"), t()],
            "('{{ x }}', { x })"
        ),
        None
    );
    assert_eq!(fires("liquid.renderFile", &[t()], "(p)"), Some("CWE-22"));
    assert_eq!(
        fires("Twig.twig", &[t()], "({ data: tpl })"),
        Some("CWE-94")
    );
    assert_eq!(fires("swig.render", &[t()], "(tpl)"), Some("CWE-94"));
    assert_eq!(fires("marko.load", &[t()], "(p)"), Some("CWE-22"));
    assert_eq!(fires("marko.compile", &[t()], "(src)"), Some("CWE-94"));
    // jQuery DOM insertion sinks (never collides with non-jQuery `.append`)
    assert_eq!(fires("$('#box').append", &[t()], "(h)"), Some("CWE-79"));
    assert_eq!(fires("$('#box').after", &[t()], "(h)"), Some("CWE-79"));
    assert_eq!(fires("$.parseHTML", &[t()], "(h)"), Some("CWE-79"));
    assert_eq!(fires("formData.append", &[s("k"), t()], "('k', v)"), None);
    // serialize-javascript unsafe flag vs safe default
    assert_eq!(
        fires("serialize", &[t()], "(data, { unsafe: true })"),
        Some("CWE-79")
    );
    assert_eq!(fires("serialize", &[t()], "(data)"), None);
    // js-yaml: v4 default `yaml.load` is SAFE; `DEFAULT_FULL_SCHEMA` is CWE-502.
    assert_eq!(fires("yaml.load", &[t()], "(raw)"), None);
    assert_eq!(
        fires(
            "yaml.load",
            &[t()],
            "(raw, { schema: yaml.DEFAULT_FULL_SCHEMA })"
        ),
        Some("CWE-502")
    );
    // ldapjs search injection (CWE-90)
    assert_eq!(
        fires(
            "ldapClient.search",
            &[s("ou=users,dc=x"), t()],
            "('ou=users,dc=x', { filter: f })"
        ),
        Some("CWE-90")
    );
    // crypto-js weak hashes & ciphers vs safe SHA256 / AES-CBC
    assert_eq!(fires("CryptoJS.MD5", &[t()], "(pw)"), Some("CWE-328"));
    assert_eq!(fires("CryptoJS.SHA1", &[t()], "(pw)"), Some("CWE-328"));
    assert_eq!(
        fires("CryptoJS.DES.encrypt", &[t(), s("k")], "(m, 'k')"),
        Some("CWE-327")
    );
    assert_eq!(
        fires("CryptoJS.RC4.encrypt", &[t(), s("k")], "(m, 'k')"),
        Some("CWE-327")
    );
    assert_eq!(
        fires(
            "CryptoJS.AES.encrypt",
            &[t(), s("k")],
            "(m, 'k', { mode: CryptoJS.mode.ECB })"
        ),
        Some("CWE-327")
    );
    assert_eq!(fires("CryptoJS.SHA256", &[t()], "(pw)"), None);
    assert_eq!(
        fires("CryptoJS.AES.encrypt", &[t(), s("k")], "(m, 'k')"),
        None
    );
}

// ---------------- 18. Misc + Prefilter + Callee Parser ----------------

#[test]
fn misc_sinks() {
    assert_eq!(
        fires("serialize.unserialize", &[t()], "(data)"),
        Some("CWE-502")
    );
    assert_eq!(
        fires("xpath.select", &[t()], "(expr, doc)"),
        Some("CWE-643")
    );
    assert_eq!(
        fires("libxmljs.parseXml", &[t()], "(xml, { noent: true })"),
        Some("CWE-611")
    );
    assert_eq!(fires("libxmljs.parseXml", &[t()], "(xml)"), None);
    assert_eq!(fires("document.write", &[t()], "(h)"), Some("CWE-79"));
    assert_eq!(
        fires(
            "el.insertAdjacentHTML",
            &[s("beforeend"), t()],
            "('beforeend', h)"
        ),
        Some("CWE-79")
    );
    assert_eq!(fires("$('#out').html", &[t()], "(h)"), Some("CWE-79"));
    assert_eq!(
        fires("window.location.assign", &[t()], "(u)"),
        Some("CWE-601")
    );
    assert_eq!(fires("window.open", &[t()], "(u)"), Some("CWE-601"));
    assert_eq!(
        match_jsts_assignment_sink("window.location.href", "next").map(|h| h.cwe),
        Some("CWE-601")
    );
    assert!(match_jsts_assignment_sink("el.textContent", "x").is_none());
    assert_eq!(fires("console.log", &[t()], "(x)"), None);
    assert_eq!(
        fires("map.set", &[s("location"), t()], "('location', x)"),
        None
    );
}

#[test]
fn prefilter_covers_sinks() {
    for src in [
        "res.send(x)",
        "res.sendRaw(x)",
        "ctx.response.body = h",
        "set.redirect = next",
        "fs.symlinkSync(a, b)",
        "child_process.exec(c)",
        "crossSpawn(c, args)",
        "zx.$`ls ${dir}`",
        "Deno.Command(c)",
        "Bun.$(c)",
        "prisma.$queryRawUnsafe(q)",
        "knex.raw(q)",
        "db.get(sql)",
        "clickhouse.command(sql)",
        "new Database('a.db').query(sql)",
        "redis.sendCommand(a)",
        "elasticClient.search(q)",
        "ldapClient.search(b, f)",
        "this.sanitizer.bypassSecurityTrustHtml(v)",
        "el.innerHTML = v",
        "NextResponse.redirect(u)",
        "redirect(302, u)",
        "fetch(u)",
        "nodeFetch(u)",
        "bent(u)",
        "new WebSocket(u)",
        "page.goto(u)",
        "page.setContent(h)",
        "page.addInitScript(c)",
        "crypto.createHash('md5')",
        "CryptoJS.MD5(pw)",
        "vm.runInNewContext(c)",
        "ejs.render(t)",
        "liquid.parseAndRender(t)",
        "Twig.twig({ data: t })",
        "marko.load(p)",
        "yaml.load(x, { schema: yaml.DEFAULT_FULL_SCHEMA })",
        "serialize(d, { unsafe: true })",
        "fs.readFileSync(p)",
        "env.BUCKET.get(k)",
        "response.download(p)",
        "c.html(p)",
        "html(p)",
        "$('#x').after(h)",
        "User.find({ $where: w })",
        "qb.where(c)",
        "User.findOne(req.body)",
        "pool.request().batch(q)",
        "collection.mapReduce(m, r)",
        "unsafeSVG(x)",
        "HTTP.call('GET', u)",
    ] {
        assert!(might_contain_jsts_sink(src), "{src}");
    }
    assert!(!might_contain_jsts_sink(
        "const a = 1 + 2;\nconsole.log(a);"
    ));
}

#[test]
fn callee_parsing_is_top_level() {
    let c = Callee::parse("reply.type('a.b/c').send");
    assert_eq!(c.bases, vec!["reply", "type", "send"]);
    let c = Callee::parse("this.route?.snapshot!.paramMap.get");
    assert_eq!(c.path(), "route.snapshot.paramMap.get");
    assert!(c.had_this);
    assert_eq!(arg_text("(a, f(b, c), 'x,y')", 2).as_deref(), Some("'x,y'"));
    assert_eq!(arg_text("foo.bar(x)(1, 2)", 1).as_deref(), Some("2"));
    assert!(is_tagged_template("sql`select ${x}`"));
    assert!(is_tagged_template("Prisma.sql`select ${x}`"));
    assert!(!is_tagged_template("`select ${x}`"));
}

#[test]
fn round4_adversarial_wrong_cwe_sanitizers_and_framework_collisions() {
    // Fastify: HTML-typed reply fires XSS; plain/JSON reply is safe; both redirect arg orders work.
    assert_eq!(
        fires("reply.type('text/html').send", &[t()], "(body)"),
        Some("CWE-79")
    );
    assert_eq!(fires("reply.send", &[t()], "({ id: req.params.id })"), None);
    assert_eq!(fires("reply.send", &[t()], "(plain)"), None);
    assert_eq!(
        fires("reply.redirect", &[n(302), t()], "(302, next)"),
        Some("CWE-601")
    );
    assert_eq!(
        fires("reply.redirect", &[t(), n(302)], "(next, 302)"),
        Some("CWE-601")
    );

    // Prisma: Unsafe variants fire SQLi even on transaction `tx`; tagged `$queryRaw` is safe.
    assert_eq!(
        fires("prisma.$queryRawUnsafe", &[t()], "(q)"),
        Some("CWE-89")
    );
    assert_eq!(fires("tx.$queryRawUnsafe", &[t()], "(q)"), Some("CWE-89"));
    assert_eq!(fires("prisma.$queryRaw", &[t()], "(`SELECT ${id}`)"), None);
    assert_eq!(
        fires("prisma.$executeRaw", &[t()], "(`DELETE ${id}`)"),
        None
    );

    // Got / require("node:child_process") / require("node:vm")
    let got_hit = match_jsts_sink("got.get", "get", &[t()], "got.get(url)").unwrap();
    assert_eq!(got_hit.cwe, "CWE-918");
    assert_eq!(got_hit.mask, 0);
    assert_eq!(
        fires("got.get", &[t()], "('https://api.example.com/u/' + id)"),
        None
    );
    assert_eq!(fires("got", &[t()], "('/api/items/' + id)"), None);
    assert_eq!(
        fires("require(\"node:child_process\").exec", &[t()], "(cmd)"),
        Some("CWE-78")
    );
    assert_eq!(
        fires("require(\"node:vm\").runInNewContext", &[t()], "(code)"),
        Some("CWE-94")
    );

    // Adversarial wrong-CWE sanitizer isolation:
    let xss_san = AbstractValue::Sanitized(san_with("DOMPurify.sanitize", &["dompurify"]).unwrap());
    let cmd_san = AbstractValue::Sanitized(san_with("shellQuote.quote", &["shell-quote"]).unwrap());
    let sql_san = AbstractValue::Sanitized(san_with("pgFormat.ident", &["pg-format"]).unwrap());
    let crlf_san = AbstractValue::Sanitized(san("encodeURIComponent").unwrap());
    let path_san =
        AbstractValue::Sanitized(san_with("sanitizeFilename", &["sanitize-filename"]).unwrap());

    // HTML sanitizer refutes XSS ONLY — never SQLi, CMDi, Path, Redirect, SSRF, or NoSQL.
    assert_eq!(
        fires("res.send", std::slice::from_ref(&xss_san), "(x)"),
        None
    );
    assert_eq!(
        fires("pool.query", std::slice::from_ref(&xss_san), "(q)"),
        Some("CWE-89")
    );
    assert_eq!(
        fires("child_process.exec", std::slice::from_ref(&xss_san), "(c)"),
        Some("CWE-78")
    );
    assert_eq!(
        fires("fs.readFileSync", std::slice::from_ref(&xss_san), "(p)"),
        Some("CWE-22")
    );
    assert_eq!(
        fires("res.redirect", std::slice::from_ref(&xss_san), "(u)"),
        Some("CWE-601")
    );
    assert_eq!(
        fires("got.get", std::slice::from_ref(&xss_san), "(u)"),
        Some("CWE-918")
    );
    assert_eq!(
        fires(
            "User.find",
            std::slice::from_ref(&xss_san),
            "({ $where: x })"
        ),
        Some("CWE-943")
    );

    // Shell quoter refutes CMDi ONLY — never XSS, SQLi, or Path.
    assert_eq!(
        fires("child_process.exec", std::slice::from_ref(&cmd_san), "(c)"),
        None
    );
    assert_eq!(
        fires("res.send", std::slice::from_ref(&cmd_san), "(x)"),
        Some("CWE-79")
    );
    assert_eq!(
        fires("pool.query", std::slice::from_ref(&cmd_san), "(q)"),
        Some("CWE-89")
    );
    assert_eq!(
        fires("fs.readFileSync", std::slice::from_ref(&cmd_san), "(p)"),
        Some("CWE-22")
    );

    // SQL identifier escaper refutes SQLi ONLY — never XSS, CMDi, or Path.
    assert_eq!(
        fires("pool.query", std::slice::from_ref(&sql_san), "(q)"),
        None
    );
    assert_eq!(
        fires("res.send", std::slice::from_ref(&sql_san), "(x)"),
        Some("CWE-79")
    );
    assert_eq!(
        fires("child_process.exec", std::slice::from_ref(&sql_san), "(c)"),
        Some("CWE-78")
    );

    // Path filename sanitizer refutes Path ONLY — never XSS, SQLi, or CMDi.
    assert_eq!(
        fires("fs.readFileSync", std::slice::from_ref(&path_san), "(p)"),
        None
    );
    assert_eq!(
        fires("res.send", std::slice::from_ref(&path_san), "(x)"),
        Some("CWE-79")
    );
    assert_eq!(
        fires("pool.query", std::slice::from_ref(&path_san), "(q)"),
        Some("CWE-89")
    );

    // `encodeURIComponent` does NOT refute XSS, Redirect, or SSRF.
    assert_eq!(
        fires("res.send", std::slice::from_ref(&crlf_san), "(x)"),
        Some("CWE-79")
    );
    assert_eq!(
        fires("res.redirect", std::slice::from_ref(&crlf_san), "(u)"),
        Some("CWE-601")
    );
    assert_eq!(
        fires("fetch", std::slice::from_ref(&crlf_san), "(u)"),
        Some("CWE-918")
    );

    // Non-sanitizers & unimported bare names MUST return None.
    assert_eq!(san("path.basename"), None);
    assert_eq!(san("path.resolve"), None);
    assert_eq!(san("mysql.escape"), None);
    assert_eq!(san("ldapEscape.dn"), None);
    assert_eq!(san("escapeHtml"), None);
    assert_eq!(san("sanitizeHtml"), None);
    assert_eq!(san("myObj.escapeHtml"), None);
}

#[test]
fn round5_prefilter_completeness_and_catalog_integrity() {
    // 1. Catalog integrity: >= 143 unique, trimmed, generic entries.
    assert!(CATALOG_FRAMEWORKS.len() >= 143);
    let mut seen = HashSet::new();
    for &entry in CATALOG_FRAMEWORKS {
        let trimmed = entry.trim();
        assert!(
            !trimmed.is_empty() && trimmed == entry,
            "bad entry: {entry:?}"
        );
        assert!(seen.insert(entry), "duplicate JS/TS catalog entry: {entry}");
        let lower = entry.to_ascii_lowercase();
        assert!(
            !lower.contains("otto_")
                && !lower.contains("juiceshop")
                && !lower.contains("benchmarktest"),
            "repo-specific entry forbidden: {entry}"
        );
    }

    // 2. Programmatic matcher <-> prefilter parity across all modeled JS/TS CWE categories.
    let cases: &[(&str, &[AbstractValue], &str, &str)] = &[
        (
            "prisma.$queryRawUnsafe",
            &[t()],
            "prisma.$queryRawUnsafe(q)",
            "CWE-89",
        ),
        ("pool.query", &[t()], "pool.query(q)", "CWE-89"),
        (
            "User.find",
            &[t()],
            "User.find({ $where: filter })",
            "CWE-943",
        ),
        ("session.run", &[t()], "session.run(cypher)", "CWE-943"),
        (
            "child_process.exec",
            &[t()],
            "child_process.exec(cmd)",
            "CWE-78",
        ),
        ("Bun.spawn", &[t()], "Bun.spawn(cmd)", "CWE-78"),
        (
            "vm.runInNewContext",
            &[t()],
            "vm.runInNewContext(code)",
            "CWE-94",
        ),
        ("ejs.render", &[t()], "ejs.render(tpl, data)", "CWE-94"),
        ("res.send", &[t()], "res.send(html)", "CWE-79"),
        (
            "sanitizer.bypassSecurityTrustHtml",
            &[t()],
            "sanitizer.bypassSecurityTrustHtml(v)",
            "CWE-79",
        ),
        ("res.redirect", &[t()], "res.redirect(next)", "CWE-601"),
        (
            "router.navigateByUrl",
            &[t()],
            "router.navigateByUrl(next)",
            "CWE-601",
        ),
        ("fs.readFileSync", &[t()], "fs.readFileSync(p)", "CWE-22"),
        ("got.get", &[t()], "got.get(url)", "CWE-918"),
        ("axios.get", &[t()], "axios.get(url)", "CWE-918"),
        (
            "serialize.unserialize",
            &[t()],
            "serialize.unserialize(raw)",
            "CWE-502",
        ),
        (
            "libxmljs.parseXml",
            &[t()],
            "libxmljs.parseXml(xml, { noent: true })",
            "CWE-611",
        ),
        ("xpath.select", &[t()], "xpath.select(expr, doc)", "CWE-643"),
        (
            "crypto.createHash",
            &[s("md5")],
            "crypto.createHash('md5')",
            "CWE-328",
        ),
        ("CryptoJS.MD5", &[t()], "CryptoJS.MD5(pw)", "CWE-328"),
    ];
    for &(callee, args, snippet, expected_cwe) in cases {
        let m = callee.rsplit('.').next().unwrap_or(callee);
        let hit = match_jsts_sink(callee, m, args, snippet)
            .unwrap_or_else(|| panic!("expected JS/TS sink for {callee}"));
        assert_eq!(hit.cwe, expected_cwe, "CWE mismatch for {callee}");
        if matches!(expected_cwe, "CWE-918" | "CWE-943" | "CWE-327" | "CWE-328") {
            assert_eq!(
                hit.mask, 0,
                "{expected_cwe} must keep mask == 0 for {callee}"
            );
        }
        assert!(
            might_contain_jsts_sink(snippet),
            "prefilter missed JS/TS sink snippet: {snippet}"
        );
    }

    // 3. Clean non-sink code is rejected by prefilter.
    assert!(!might_contain_jsts_sink(
        "export function double(n: number) { return n * 2; }"
    ));
}
