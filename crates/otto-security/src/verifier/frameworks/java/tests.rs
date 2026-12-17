//! Unit tests for the Java framework catalog: preserves 100% of original tests plus
//! True Positive detection, False Positive refutation, safe exemption, and catalog integrity
//! tests for every modelled framework.

use super::*;
use crate::verifier::eval::{
    CWE_MASK_ALL_INJECTION, CWE_MASK_CMDI, CWE_MASK_CRLF, CWE_MASK_LDAPI, CWE_MASK_PATH,
    CWE_MASK_REDIRECT, CWE_MASK_SQLI, CWE_MASK_XPATHI, CWE_MASK_XSS, CWE_MASK_XXE,
};
use AbstractValue::{Clean, ConstBool, ConstStr, SafeFor, Sanitized, Tainted, Unknown};

fn s(v: &str) -> AbstractValue {
    ConstStr(v.to_owned())
}

/// Mirrors interpreter usage: the sink fires when it is unconditional or a relevant
/// argument (or the receiver value) is tainted for the hit's CWE mask.
fn fires_with(
    obj: &str,
    recv: Option<&str>,
    m: &str,
    recv_val: AbstractValue,
    args: &[AbstractValue],
) -> Option<&'static str> {
    let hit = match_framework_sink(obj, recv, m, args)?;
    if hit.scope == SinkArgScope::Unconditional {
        return Some(hit.cwe);
    }
    hit.relevant_args(Some(&recv_val), args)
        .iter()
        .any(|v| v.is_tainted_for(hit.mask))
        .then_some(hit.cwe)
}

fn fires(obj: &str, recv: Option<&str>, m: &str, args: &[AbstractValue]) -> Option<&'static str> {
    fires_with(obj, recv, m, Unknown, args)
}

fn scope_of(obj: &str, recv: Option<&str>, m: &str) -> Option<SinkArgScope> {
    match_framework_sink(obj, recv, m, &[]).map(|h| h.scope)
}

fn ctor_fires(ctor_ty: &str, args: &[AbstractValue]) -> Option<&'static str> {
    let hit = match_framework_constructor_sink(ctor_ty, args)?;
    if hit.scope == SinkArgScope::Unconditional {
        return Some(hit.cwe);
    }
    hit.relevant_args(None, args)
        .iter()
        .any(|v| v.is_tainted_for(hit.mask))
        .then_some(hit.cwe)
}

// ---- parameter annotation parsing --------------------------------------------------------

#[test]
fn annotation_parser_handles_args_qualifiers_and_literals() {
    assert!(is_annotated_source_param(
        r#"@RequestParam(value = "a)b", required = false) String q"#
    ));
    assert!(is_annotated_source_param(
        "@org.springframework.web.bind.annotation.RequestParam String q"
    ));
    assert!(is_annotated_source_param(
        "final @PathVariable(\"id\") String id"
    ));
    assert!(is_annotated_source_param(
        "@Valid @RequestBody Map<String, Object> body"
    ));
    assert!(is_annotated_source_param("@RequestParam List<Long> ids"));
    assert!(is_annotated_source_param("@RequestParam(')') char c"));
    assert!(!is_annotated_source_param(
        "@Value(\"${app.name}\") String name"
    ));
    assert!(!is_annotated_source_param("String plain"));
    assert!(!is_annotated_source_param("@RequestAttribute String attr"));
}

#[test]
fn scalar_typed_params_are_not_sources() {
    assert!(!is_annotated_source_param("@RequestParam int page"));
    assert!(!is_annotated_source_param("@PathVariable(\"id\") Long id"));
    assert!(!is_annotated_source_param(
        "@QueryParam(\"u\") java.util.UUID u"
    ));
    assert!(!is_annotated_source_param("@QueryValue boolean flag"));
    assert!(!is_annotated_source_param("@RequestParam long... ids"));
}

// ---- 1. Spring --------------------------------------------------------------------------

#[test]
fn spring_annotated_sources() {
    for p in [
        "@RequestParam String q",
        "@PathVariable String id",
        "@RequestBody String body",
        "@RequestHeader(\"X-Token\") String token",
        "@CookieValue(\"sid\") String sid",
        "@MatrixVariable String mv",
        "@RequestPart(\"file\") MultipartFile file",
        "@ModelAttribute UserForm form",
    ] {
        assert!(is_annotated_source_param(p), "{p}");
    }
}

#[test]
fn spring_request_sources() {
    assert!(is_framework_request_type("MultipartFile"));
    assert!(is_framework_request_type("ServerHttpRequest"));
    assert!(is_framework_source_call(
        Some("MultipartFile"),
        "file",
        "getOriginalFilename"
    ));
    assert!(is_framework_source_call(
        Some("ServerRequest"),
        "request",
        "queryParam"
    ));
    assert!(is_framework_source_call(
        None,
        "exchange.getRequest()",
        "getQueryParams"
    ));
    assert!(is_framework_source_call(
        Some("WebRequest"),
        "webRequest",
        "getParameter"
    ));
    assert!(!is_framework_source_call(
        Some("MultipartFile"),
        "file",
        "isEmpty"
    ));
}

#[test]
fn spring_jdbc_checks_only_sql_argument() {
    for m in [
        "query",
        "queryForObject",
        "queryForList",
        "update",
        "execute",
    ] {
        assert_eq!(
            fires("jdbcTemplate", Some("JdbcTemplate"), m, &[Tainted]),
            Some("CWE-89"),
            "{m}"
        );
        assert_eq!(
            fires(
                "jdbcTemplate",
                Some("JdbcTemplate"),
                m,
                &[s("SELECT * FROM t WHERE id = ?"), Tainted]
            ),
            None,
            "{m} with bound parameter"
        );
    }
    // `batchUpdate(String... sql)` accepts multiple SQL statements -> `All` scope.
    assert_eq!(
        scope_of("jdbcTemplate", Some("JdbcTemplate"), "batchUpdate"),
        Some(SinkArgScope::All)
    );
    assert_eq!(
        fires(
            "jdbcTemplate",
            Some("JdbcTemplate"),
            "batchUpdate",
            &[s("DELETE FROM a"), Tainted]
        ),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "namedJdbc",
            Some("NamedParameterJdbcTemplate"),
            "query",
            &[Tainted, Unknown]
        ),
        Some("CWE-89")
    );
    assert_eq!(
        scope_of("jdbcTemplate", None, "query"),
        Some(SinkArgScope::Index(0))
    );
    assert_eq!(
        fires("jdbcClient", Some("JdbcClient"), "sql", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("JpaSort", None, "unsafe", &[Clean, Tainted]),
        Some("CWE-89")
    );
}

#[test]
fn spring_spel_ssrf_ldap_and_mongo() {
    assert_eq!(
        fires(
            "new SpelExpressionParser()",
            None,
            "parseExpression",
            &[Tainted]
        ),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "parser",
            Some("ExpressionParser"),
            "parseExpression",
            &[s("1 + 1")]
        ),
        None
    );
    assert_eq!(
        fires(
            "restTemplate",
            Some("RestTemplate"),
            "getForObject",
            &[Tainted, Clean]
        ),
        Some("CWE-918")
    );
    // URI template variable in trailing arg (`"http://{h}/x"`, String.class, h) must fire!
    assert_eq!(
        fires(
            "restTemplate",
            Some("RestTemplate"),
            "getForObject",
            &[s("http://{h}/x"), Clean, Tainted]
        ),
        Some("CWE-918")
    );
    assert_eq!(
        fires(
            "webClient.get()",
            None,
            "uri",
            &[s("http://{h}/x"), Tainted]
        ),
        Some("CWE-918")
    );
    // RestTemplate.execute is an HTTP call, never SQL.
    let hit =
        match_framework_sink("restTemplate", Some("RestTemplate"), "execute", &[Tainted]).unwrap();
    assert_eq!(hit.cwe, "CWE-918");
    assert_eq!(
        fires("webClient.get()", None, "uri", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("WebClient", None, "create", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("WebClient.builder()", None, "baseUrl", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires(
            "ldapTemplate",
            Some("LdapTemplate"),
            "search",
            &[s("ou=people"), Tainted, Unknown]
        ),
        Some("CWE-90")
    );
    assert_eq!(
        fires(
            "mongoTemplate",
            Some("MongoTemplate"),
            "executeCommand",
            &[Tainted]
        ),
        Some("CWE-943")
    );
    assert_eq!(
        fires(
            "ResponseEntity.status(HttpStatus.FOUND)",
            None,
            "location",
            &[Tainted]
        ),
        Some("CWE-601")
    );
    assert_eq!(
        fires("resourceLoader", None, "getResource", &[Tainted]),
        Some("CWE-22")
    );
}

#[test]
fn spring_sanitizers_are_cwe_typed() {
    let html = framework_sanitizer_mask("HtmlUtils", "htmlEscape").unwrap();
    assert_eq!(html, CWE_MASK_XSS);
    assert!(Sanitized(html).is_provably_safe_for(CWE_MASK_XSS));
    assert!(Sanitized(html).is_tainted_for(CWE_MASK_SQLI));
    // Loose receiver suffix must NOT match Spring `HtmlUtils`.
    assert_eq!(framework_sanitizer_mask("myHtmlUtils", "htmlEscape"), None);
    assert_eq!(
        framework_sanitizer_mask("org.springframework.web.util.HtmlUtils", "htmlEscape"),
        Some(CWE_MASK_XSS)
    );
    // JS escaping does NOT neutralize HTML tags (`<`/`>`).
    assert_eq!(
        framework_sanitizer_mask("JavaScriptUtils", "javaScriptEscape"),
        None
    );
    // URL-component encoding neutralizes XSS + CRLF, NEVER open redirect.
    let full = framework_sanitizer_mask("UriUtils", "encode").unwrap();
    assert_eq!(full, CWE_MASK_XSS | CWE_MASK_CRLF);
    assert_eq!(full & CWE_MASK_REDIRECT, 0);
    let path = framework_sanitizer_mask("UriUtils", "encodePath").unwrap();
    assert_eq!(path, CWE_MASK_CRLF);
    assert_eq!(framework_sanitizer_mask("UriUtils", "decode"), None);
    assert_eq!(
        framework_sanitizer_mask("NumberUtils", "parseNumber"),
        Some(CWE_MASK_ALL_INJECTION)
    );
}

// ---- 2. Servlet / JSP -------------------------------------------------------------------

#[test]
fn servlet_sources() {
    for ty in ["HttpServletRequest", "ServletRequest", "Cookie", "Part"] {
        assert!(is_framework_request_type(ty), "{ty}");
    }
    assert!(!is_framework_request_type("HttpServletResponse"));
    assert!(is_framework_source_call(
        Some("HttpServletRequest"),
        "request",
        "getParameter"
    ));
    assert!(is_framework_source_call(Some("Cookie"), "c", "getValue"));
    assert!(is_framework_source_call(
        Some("Part"),
        "part",
        "getSubmittedFileName"
    ));
    assert!(!is_framework_source_call(
        Some("HttpServletRequest"),
        "request",
        "getMethod"
    ));
}

#[test]
fn servlet_sinks() {
    assert_eq!(
        fires("response", None, "sendRedirect", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(fires("response", None, "sendRedirect", &[s("/home")]), None);
    assert_eq!(
        fires(
            "response",
            Some("HttpServletResponse"),
            "setHeader",
            &[s("X-A"), Tainted]
        ),
        Some("CWE-113")
    );
    assert_eq!(
        fires("response.getWriter()", None, "println", &[Tainted]),
        Some("CWE-79")
    );
    assert_eq!(
        fires("out", Some("JspWriter"), "print", &[Tainted]),
        Some("CWE-79")
    );
    assert_eq!(
        fires(
            "session",
            Some("HttpSession"),
            "setAttribute",
            &[s("user"), Tainted]
        ),
        Some("CWE-501")
    );
    assert_eq!(
        fires("request", None, "getRequestDispatcher", &[Tainted]),
        Some("CWE-22")
    );
    assert_eq!(
        fires(
            "getServletContext()",
            Some("ServletContext"),
            "getResourceAsStream",
            &[Tainted]
        ),
        Some("CWE-22")
    );
}

#[test]
fn servlet_non_fp() {
    // A file PrintWriter is not an HTTP response.
    assert!(match_framework_sink("pw", Some("PrintWriter"), "println", &[Tainted]).is_none());
    // Outbound request headers are not response header injection.
    assert!(
        match_framework_sink("httpGet", Some("HttpGet"), "setHeader", &[s("A"), Tainted]).is_none()
    );
}

// ---- 3. Hibernate / JPA -----------------------------------------------------------------

#[test]
fn jpa_hibernate_check_only_query_text() {
    assert_eq!(
        fires("em", Some("EntityManager"), "createQuery", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "entityManager",
            None,
            "createNativeQuery",
            &[Tainted, Clean]
        ),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "em",
            Some("EntityManager"),
            "createQuery",
            &[s("FROM User u WHERE u.id = :id"), Tainted]
        ),
        None
    );
    assert_eq!(
        fires(
            "sessionFactory.getCurrentSession()",
            None,
            "createSQLQuery",
            &[Tainted]
        ),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "session",
            Some("Session"),
            "createQuery",
            &[s("from User"), Tainted]
        ),
        None
    );
    assert_eq!(
        fires("Restrictions", None, "sqlRestriction", &[Tainted]),
        Some("CWE-89")
    );
    // An unrelated `createQuery` (e.g. a search DSL) is not matched.
    assert!(match_framework_sink("queryBuilder", None, "createQuery", &[Tainted]).is_none());
}

// ---- 4. MyBatis -------------------------------------------------------------------------

#[test]
fn mybatis_mapper_calls_are_safe_and_raw_sql_is_not() {
    // Mapped statement id + bound parameter: not a sink.
    for m in ["selectList", "selectOne", "insert", "update", "delete"] {
        assert!(
            match_framework_sink(
                "sqlSession",
                Some("SqlSession"),
                m,
                &[s("ns.find"), Tainted]
            )
            .is_none(),
            "{m}"
        );
    }
    assert_eq!(
        fires("sqlRunner", Some("SqlRunner"), "selectAll", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("new SQL()", None, "WHERE", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(fires("new SQL()", None, "WHERE", &[s("id = #{id}")]), None);
    assert_eq!(
        fires("queryWrapper", None, "last", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("wrapper", None, "inSql", &[s("id"), Tainted]),
        Some("CWE-89")
    );
    // MyBatis-Plus boolean-condition overloads shift all args by 1; `All` scope catches both.
    assert_eq!(
        fires(
            "wrapper",
            None,
            "inSql",
            &[ConstBool(true), s("id"), Tainted]
        ),
        Some("CWE-89")
    );
    assert_eq!(
        fires("wrapper", None, "apply", &[ConstBool(true), Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("wrapper", None, "inSql", &[Tainted, s("select id from t")]),
        Some("CWE-89")
    );
}

// ---- 5. Jakarta REST / Quarkus ----------------------------------------------------------

#[test]
fn jaxrs_sources_and_sinks() {
    for p in [
        "@QueryParam(\"q\") String q",
        "@PathParam(\"id\") String id",
        "@HeaderParam(\"X\") String x",
        "@CookieParam(\"c\") String c",
        "@FormParam(\"f\") String f",
        "@RestQuery String q",
    ] {
        assert!(is_annotated_source_param(p), "{p}");
    }
    assert!(is_framework_request_type("UriInfo"));
    assert!(is_framework_source_call(
        Some("UriInfo"),
        "uriInfo",
        "getQueryParameters"
    ));
    assert!(is_framework_source_call(None, "headers", "getHeaderString"));
    assert_eq!(
        fires("Response", None, "seeOther", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(
        fires("Response", None, "temporaryRedirect", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(
        fires("Response.ok()", None, "location", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(
        fires("client", Some("Client"), "target", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires(
            "ClientBuilder.newClient()",
            None,
            "target",
            &[s("https://api.example.com")]
        ),
        None
    );
    assert_eq!(
        fires(
            "RestClientBuilder.newBuilder()",
            None,
            "baseUri",
            &[Tainted]
        ),
        Some("CWE-918")
    );
}

// ---- 6. Micronaut -----------------------------------------------------------------------

#[test]
fn micronaut_sources_and_sinks() {
    for p in [
        "@QueryValue String q",
        "@PathVariable String id",
        "@Header(\"X-Token\") String token",
        "@CookieValue(\"sid\") String sid",
        "@Body String body",
    ] {
        assert!(is_annotated_source_param(p), "{p}");
    }
    // Outbound `HttpRequest` / `RequestEntity` must NOT be treated as inbound request types.
    assert!(!is_framework_request_type("HttpRequest"));
    assert!(!is_framework_request_type("RequestEntity"));
    assert!(is_framework_source_call(
        Some("HttpRequest"),
        "request",
        "getParameters"
    ));
    assert!(!is_framework_source_call(
        Some("HttpRequest"),
        "request",
        "getUri"
    ));
    assert!(!is_framework_source_call(
        Some("RequestEntity"),
        "entity",
        "getBody"
    ));
    assert_eq!(
        fires("httpClient.toBlocking()", None, "retrieve", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("client", Some("HttpClient"), "exchange", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("HttpRequest", None, "GET", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("HttpResponse", None, "redirect", &[Tainted]),
        Some("CWE-601")
    );
}

// ---- 7. Vert.x --------------------------------------------------------------------------

#[test]
fn vertx_sources_and_sinks() {
    assert!(is_framework_request_type("RoutingContext"));
    assert!(is_framework_source_call(
        Some("RoutingContext"),
        "ctx",
        "queryParam"
    ));
    assert!(is_framework_source_call(None, "ctx", "pathParam"));
    assert!(is_framework_source_call(None, "ctx.request()", "getParam"));
    assert!(is_framework_source_call(
        Some("HttpServerRequest"),
        "req",
        "getHeader"
    ));
    assert_eq!(
        fires("pool", Some("Pool"), "preparedQuery", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("client", Some("SqlClient"), "query", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "pool",
            Some("Pool"),
            "preparedQuery",
            &[s("SELECT * FROM t WHERE id = $1")]
        ),
        None
    );
    // `.execute(Tuple.of(tainted))` binds values: not SQL.
    assert!(match_framework_sink("pool.preparedQuery(sql)", None, "execute", &[Tainted]).is_none());
    assert_eq!(
        fires("ctx.response()", None, "end", &[Tainted]),
        Some("CWE-79")
    );
    assert_eq!(
        fires("ctx", Some("RoutingContext"), "redirect", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(
        fires("vertx.fileSystem()", None, "readFile", &[Tainted]),
        Some("CWE-22")
    );
    assert_eq!(
        fires("fs", Some("FileSystem"), "open", &[Tainted, Unknown]),
        Some("CWE-22")
    );
    assert_eq!(fires("client", None, "getAbs", &[Tainted]), Some("CWE-918"));
}

// ---- 8. Struts 2 ------------------------------------------------------------------------

#[test]
fn struts_sources_and_ognl() {
    assert!(is_framework_source_call(
        None,
        "ActionContext.getContext()",
        "getParameters"
    ));
    assert!(is_framework_source_call(
        None,
        "ServletActionContext.getRequest()",
        "getParameter"
    ));
    assert_eq!(
        fires("Ognl", None, "getValue", &[Tainted, Unknown, Unknown]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("Ognl", None, "setValue", &[Tainted, Unknown, Unknown]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("Ognl", None, "getValue", &[s("name"), Tainted, Unknown]),
        None
    );
    assert_eq!(
        fires(
            "ActionContext.getContext().getValueStack()",
            None,
            "findValue",
            &[Tainted]
        ),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "TextParseUtil",
            None,
            "translateVariables",
            &[Tainted, Unknown]
        ),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "ServletActionContext.getResponse()",
            None,
            "sendRedirect",
            &[Tainted]
        ),
        Some("CWE-601")
    );
    assert_eq!(
        framework_sanitizer_mask("TextUtils", "htmlEncode"),
        Some(CWE_MASK_XSS)
    );
}

// ---- 9. Play ----------------------------------------------------------------------------

#[test]
fn play_sources_and_sinks() {
    assert!(is_framework_source_call(
        Some("Request"),
        "request",
        "queryString"
    ));
    assert!(is_framework_source_call(
        Some("Request"),
        "request",
        "getQueryString"
    ));
    assert!(is_framework_source_call(
        Some("RequestHeader"),
        "rh",
        "header"
    ));
    // Outbound `okhttp3.Request` methods (`url`, `header`, `headers`, `body`) must NOT be sources.
    for m in ["url", "header", "headers", "body"] {
        assert!(
            !is_framework_source_call(Some("Request"), "request", m),
            "okhttp3.Request.{m} must not be treated as inbound source"
        );
    }
    assert!(is_framework_source_call(
        Some("RequestHeader"),
        "rh",
        "cookie"
    ));
    assert_eq!(
        fires("Results", None, "redirect", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(fires("", None, "redirect", &[Tainted]), Some("CWE-601"));
    assert_eq!(fires("", None, "redirect", &[s("/login")]), None);
    assert_eq!(
        fires("ws", Some("WSClient"), "url", &[Tainted]),
        Some("CWE-918")
    );
}

// ---- 10. Dropwizard / JDBI / jOOQ -------------------------------------------------------

#[test]
fn jdbi_and_jooq() {
    for m in ["createQuery", "createUpdate", "execute", "select"] {
        assert_eq!(
            fires("handle", Some("Handle"), m, &[Tainted]),
            Some("CWE-89"),
            "{m}"
        );
        assert_eq!(
            fires(
                "handle",
                Some("Handle"),
                m,
                &[s("SELECT * FROM t WHERE id = ?"), Tainted]
            ),
            None,
            "{m} bound"
        );
    }
    assert_eq!(
        fires("jerseyClient", Some("JerseyClient"), "target", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("dsl", Some("DSLContext"), "fetch", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(fires("DSL", None, "condition", &[Tainted]), Some("CWE-89"));
}

#[test]
fn generic_execute_is_never_sql() {
    for (obj, recv) in [
        ("httpClient", Some("CloseableHttpClient")),
        ("client", Some("HttpClient")),
        ("executor", Some("ExecutorService")),
        ("client.newCall(request)", None),
        ("commandHandler", Some("CommandHandler")),
        ("requestHandler", None),
        ("task", None),
    ] {
        let hit = match_framework_sink(obj, recv, "execute", &[Tainted]);
        assert!(hit.is_none_or(|h| h.cwe != "CWE-89"), "{obj}");
    }
    assert_eq!(
        fires("this.handle", None, "createQuery", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("jdbiHandle", None, "select", &[Tainted]),
        Some("CWE-89")
    );
}

// ---- 11. Netty / Undertow / Javalin / SparkJava -----------------------------------------

#[test]
fn netty_undertow_sources() {
    assert!(is_framework_request_type("FullHttpRequest"));
    assert!(is_framework_source_call(
        None,
        "new QueryStringDecoder(req.uri())",
        "parameters"
    ));
    assert!(is_framework_source_call(
        Some("QueryStringDecoder"),
        "decoder",
        "parameters"
    ));
    assert!(is_framework_source_call(
        Some("FullHttpRequest"),
        "req",
        "uri"
    ));
    assert!(is_framework_source_call(
        Some("HttpServerExchange"),
        "exchange",
        "getQueryParameters"
    ));
    assert!(is_framework_source_call(
        None,
        "exchange",
        "getRequestCookies"
    ));
    assert_eq!(
        fires("exchange.getResponseSender()", None, "send", &[Tainted]),
        Some("CWE-79")
    );
}

#[test]
fn javalin_and_spark() {
    for m in [
        "queryParam",
        "pathParam",
        "formParam",
        "header",
        "cookie",
        "body",
    ] {
        assert!(is_framework_source_call(Some("Context"), "ctx", m), "{m}");
    }
    assert!(!is_framework_source_call(Some("Context"), "ctx", "status"));
    assert_eq!(
        fires("ctx", Some("Context"), "html", &[Tainted]),
        Some("CWE-79")
    );
    assert_eq!(fires("ctx", None, "redirect", &[Tainted]), Some("CWE-601"));
    for m in ["queryParams", "params", "splat", "queryMap"] {
        assert!(is_framework_source_call(Some("Request"), "req", m), "{m}");
    }
    assert_eq!(fires("res", None, "redirect", &[Tainted]), Some("CWE-601"));
    assert_eq!(fires("res", None, "body", &[Tainted]), Some("CWE-79"));
}

// ---- 12. Ecosystem libraries ------------------------------------------------------------

#[test]
fn deserialization_sinks() {
    assert_eq!(
        fires("mapper", Some("ObjectMapper"), "enableDefaultTyping", &[]),
        Some("CWE-502")
    );
    // `activateDefaultTyping` with a `PolymorphicTypeValidator` arg must NOT fire unconditional High.
    assert!(match_framework_sink(
        "mapper",
        Some("ObjectMapper"),
        "activateDefaultTyping",
        &[Unknown]
    )
    .is_none());
    assert_eq!(
        fires("mapper", Some("ObjectMapper"), "activateDefaultTyping", &[]),
        Some("CWE-502")
    );
    assert_eq!(
        fires(
            "ParserConfig.getGlobalInstance()",
            None,
            "setAutoTypeSupport",
            &[ConstBool(true)]
        ),
        Some("CWE-502")
    );
    assert!(match_framework_sink(
        "ParserConfig.getGlobalInstance()",
        None,
        "setAutoTypeSupport",
        &[ConstBool(false)]
    )
    .is_none());
    assert_eq!(
        fires("xstream", Some("XStream"), "fromXML", &[Tainted]),
        Some("CWE-502")
    );
    assert_eq!(
        fires("new Yaml()", None, "load", &[Tainted]),
        Some("CWE-502")
    );
    assert!(
        match_framework_sink("new Yaml(new SafeConstructor())", None, "load", &[Tainted]).is_none()
    );
    assert_eq!(
        fires_with("ois", Some("ObjectInputStream"), "readObject", Tainted, &[]),
        Some("CWE-502")
    );
    assert_eq!(
        fires_with("ois", Some("ObjectInputStream"), "readObject", Clean, &[]),
        None
    );
    assert!(match_framework_sink(
        "vois",
        Some("ValidatingObjectInputStream"),
        "readObject",
        &[]
    )
    .is_none());
    assert_eq!(
        fires("kryo", Some("Kryo"), "readClassAndObject", &[Tainted]),
        Some("CWE-502")
    );
}

#[test]
fn code_and_template_injection_sinks() {
    assert_eq!(
        fires(
            "Velocity",
            None,
            "evaluate",
            &[Unknown, Unknown, s("tag"), Tainted]
        ),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "Velocity",
            None,
            "evaluate",
            &[Unknown, Unknown, Tainted, s("Hello $name")]
        ),
        None
    );
    assert_eq!(
        fires("manager.getEngineByName(\"js\")", None, "eval", &[Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("engine", Some("ScriptEngine"), "eval", &[Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("MVEL", None, "eval", &[Tainted, Unknown]),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "loader",
            Some("StringTemplateLoader"),
            "putTemplate",
            &[s("t"), Tainted]
        ),
        Some("CWE-94")
    );
    assert_eq!(
        fires("new GroovyShell()", None, "evaluate", &[Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("jexl", Some("JexlEngine"), "createExpression", &[Tainted]),
        Some("CWE-94")
    );
    let ctor = match_framework_constructor_sink("freemarker.template.Template", &[]).unwrap();
    assert_eq!(ctor.scope, SinkArgScope::All);
    // Rhino: `compileString` takes source at arg 0; `evaluateString` takes source at arg 1.
    assert_eq!(
        fires(
            "cx",
            None,
            "compileString",
            &[Tainted, s("x"), Clean, Clean]
        ),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "cx",
            None,
            "compileString",
            &[s("1+1"), Tainted, Clean, Clean]
        ),
        None
    );
    assert_eq!(
        fires(
            "cx",
            None,
            "evaluateString",
            &[Unknown, Tainted, s("x"), Clean, Clean]
        ),
        Some("CWE-94")
    );
}

#[test]
fn http_client_ssrf_sinks() {
    assert_eq!(
        fires("new Request.Builder()", None, "url", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(fires("HttpUrl", None, "parse", &[Tainted]), Some("CWE-918"));
    assert_eq!(fires("Request", None, "get", &[Tainted]), Some("CWE-918"));
    assert_eq!(
        fires("ClassicRequestBuilder", None, "get", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("HttpRequest.newBuilder()", None, "uri", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("Feign.builder()", None, "target", &[Unknown, Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires_with("new URL(target)", None, "openConnection", Tainted, &[]),
        Some("CWE-918")
    );
    for ty in [
        "HttpGet",
        "HttpPost",
        "org.apache.http.client.methods.HttpPut",
    ] {
        let h = match_framework_constructor_sink(ty, &[Tainted]).unwrap();
        assert_eq!(
            (h.cwe, h.scope),
            ("CWE-918", SinkArgScope::Index(0)),
            "{ty}"
        );
        assert_eq!(h.mask, 0);
    }
    assert_eq!(
        match_framework_constructor_sink("RedirectView", &[])
            .unwrap()
            .cwe,
        "CWE-601"
    );
    assert!(match_framework_constructor_sink("StringBuilder", &[]).is_none());
    // OkHttp `client.newCall(request).execute()` is not a sink at all.
    assert!(match_framework_sink("client.newCall(request)", None, "execute", &[]).is_none());
}

#[test]
fn ecosystem_sanitizers_are_cwe_typed() {
    assert_eq!(
        framework_sanitizer_mask("Encode", "forHtml"),
        Some(CWE_MASK_XSS)
    );
    // JS/CDATA/XML-comment/CSS encoders do NOT neutralize HTML `<`/`>` in HTML body context.
    for (obj, m) in [
        ("Encode", "forJavaScript"),
        ("Encode", "forJavaScriptBlock"),
        ("Encode", "forCDATA"),
        ("Encode", "forXmlComment"),
        ("Encode", "forCssString"),
        ("StringEscapeUtils", "escapeEcmaScript"),
        ("StringEscapeUtils", "escapeJavaScript"),
        ("JavaScriptEscape", "escapeJavaScript"),
        ("ESAPI.encoder()", "encodeForJavaScript"),
    ] {
        assert_eq!(framework_sanitizer_mask(obj, m), None, "{obj}.{m}");
    }
    // URL-component encoding neutralizes XSS + CRLF, NEVER open redirect.
    assert_eq!(
        framework_sanitizer_mask("Encode", "forUriComponent"),
        Some(CWE_MASK_XSS | CWE_MASK_CRLF)
    );
    assert_eq!(
        framework_sanitizer_mask("ESAPI.encoder()", "encodeForURL"),
        Some(CWE_MASK_XSS | CWE_MASK_CRLF)
    );
    // `encodeForSQL` (no quotes -> numeric SQLi bypass) and `encodeForDN` (no `*()` filter
    // escaping) must NOT be credited as SQLi / LDAP-filter sanitizers.
    assert_eq!(
        framework_sanitizer_mask("ESAPI.encoder()", "encodeForSQL"),
        None
    );
    assert_eq!(
        framework_sanitizer_mask("ESAPI.encoder()", "encodeForDN"),
        None
    );
    assert_eq!(
        framework_sanitizer_mask("ESAPI.encoder()", "encodeForOS"),
        Some(CWE_MASK_CMDI)
    );
    assert_eq!(
        framework_sanitizer_mask("ESAPI.encoder()", "encodeForLDAP"),
        Some(CWE_MASK_LDAPI)
    );
    assert_eq!(
        framework_sanitizer_mask("ESAPI.encoder()", "encodeForXPath"),
        Some(CWE_MASK_XPATHI)
    );
    assert_eq!(
        framework_sanitizer_mask("ESAPI.validator()", "getValidFileName"),
        Some(CWE_MASK_PATH)
    );
    assert_eq!(framework_sanitizer_input_index("encodeForOS"), 1);
    assert_eq!(framework_sanitizer_input_index("getValidFileName"), 1);
    assert_eq!(framework_sanitizer_input_index("forHtml"), 0);
    assert_eq!(
        framework_sanitizer_mask("StringEscapeUtils", "escapeHtml4"),
        Some(CWE_MASK_XSS)
    );
    // Basename-style path helpers return `".."` for `".."` and must NOT carry CWE_MASK_PATH.
    assert_eq!(framework_sanitizer_mask("FilenameUtils", "getName"), None);
    assert_eq!(
        framework_sanitizer_mask("FilenameUtils", "getBaseName"),
        None
    );
    assert_eq!(
        framework_sanitizer_mask("StringUtils", "normalizeSpace"),
        Some(CWE_MASK_CRLF)
    );
    assert_eq!(
        framework_sanitizer_mask("HtmlEscapers.htmlEscaper()", "escape"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        framework_sanitizer_mask("UrlEscapers.urlPathSegmentEscaper()", "escape"),
        Some(CWE_MASK_CRLF)
    );
    assert_eq!(
        framework_sanitizer_mask("Jsoup", "clean"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        framework_sanitizer_mask("Sanitizers.FORMATTING", "sanitize"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(framework_sanitizer_mask("myPolicy", "sanitize"), None);
    assert_eq!(
        framework_sanitizer_mask("HtmlEscape", "escapeHtml5"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        framework_sanitizer_mask("Ints", "tryParse"),
        Some(CWE_MASK_ALL_INJECTION)
    );
    // Loose receiver suffixes & bare calls must never match library sanitizers.
    for (obj, m) in [
        ("", "htmlEscape"),
        ("myEncode", "forHtml"),
        ("customEncoder", "encodeForHTML"),
        ("myStringEscapeUtils", "escapeHtml4"),
        ("myJsoup", "clean"),
        ("text", "escape"),
        ("Encode", "toString"),
        ("list", "sanitize"),
    ] {
        assert_eq!(framework_sanitizer_mask(obj, m), None, "{obj}.{m}");
    }
    // An HTML escaper never refutes SQLi / command / path / redirect findings.
    for (obj, m) in [
        ("Encode", "forHtml"),
        ("Jsoup", "clean"),
        ("StringEscapeUtils", "escapeHtml4"),
    ] {
        let v = Sanitized(framework_sanitizer_mask(obj, m).unwrap());
        for mask in [
            CWE_MASK_SQLI,
            CWE_MASK_CMDI,
            CWE_MASK_PATH,
            CWE_MASK_REDIRECT,
        ] {
            assert!(v.is_tainted_for(mask), "{obj}.{m} vs {mask}");
        }
    }
}

#[test]
fn spring_ldap_safe_builders_and_fixed_host_ssrf_prefix() {
    // Safe Spring LDAP `EqualsFilter("uid", tainted).encode()` -> LDAP-sanitized, SQLi-tainted.
    let f = eval_safe_builder_ctor("EqualsFilter", &[s("uid"), Tainted]).unwrap();
    assert!(!f.is_tainted_for(CWE_MASK_LDAPI));
    assert!(f.is_tainted_for(CWE_MASK_SQLI));
    let enc = eval_safe_builder_call("ef", Some("EqualsFilter"), &f, "encode", &[]).unwrap();
    assert!(!enc.is_tainted_for(CWE_MASK_LDAPI));
    // Tainted attribute name in `EqualsFilter(taintedAttr, "x")` stays Tainted!
    let bad = eval_safe_builder_ctor("EqualsFilter", &[Tainted, s("x")]).unwrap();
    assert!(bad.is_tainted_for(CWE_MASK_LDAPI));
    // `LdapQueryBuilder.query().where("uid").is(tainted)` -> LDAP-sanitized.
    let q = eval_safe_builder_call("LdapQueryBuilder", None, &Unknown, "query", &[]).unwrap();
    assert_eq!(q, SafeFor(CWE_MASK_LDAPI));
    let w =
        eval_safe_builder_call("LdapQueryBuilder.query()", None, &q, "where", &[s("uid")]).unwrap();
    let pred = eval_safe_builder_call(
        "LdapQueryBuilder.query().where(\"uid\")",
        None,
        &w,
        "is",
        &[Tainted],
    )
    .unwrap();
    assert!(!pred.is_tainted_for(CWE_MASK_LDAPI));
    assert!(pred.is_tainted_for(CWE_MASK_SQLI));

    // Fixed-host SSRF prefix checks.
    assert!(is_fixed_host_url_prefix("https://api.x/users/"));
    assert!(is_fixed_host_url_prefix("http://internal.svc:8080/v1/"));
    assert!(is_fixed_host_url_prefix("https://api.x/users/{id}"));
    assert!(!is_fixed_host_url_prefix("http://{h}/x"));
    assert!(!is_fixed_host_url_prefix("https://api.x"));
    assert!(!is_fixed_host_url_prefix("https://"));
    assert!(!is_fixed_host_url_prefix("https://user@api.x/"));
    assert!(!is_fixed_host_url_prefix("/relative/path/"));
}

// ---- 12-13. Extra SQL / CQL data access libraries ----------------------------------------

#[test]
fn querydsl_eclipselink_ebean_sql2o_dbutils_r2dbc() {
    assert_eq!(
        fires("Expressions", None, "stringTemplate", &[Tainted, Unknown]),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "Expressions",
            None,
            "booleanTemplate",
            &[s("{0} = 1"), Tainted]
        ),
        None
    );
    assert_eq!(
        fires("Expressions", None, "numberTemplate", &[Clean, Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("session", None, "executeSQL", &[Tainted]),
        Some("CWE-89")
    );
    let ctor = match_framework_constructor_sink("SQLCall", &[Tainted]).unwrap();
    assert_eq!((ctor.cwe, ctor.scope), ("CWE-89", SinkArgScope::Index(0)));
    assert_eq!(fires("DB", None, "sqlQuery", &[Tainted]), Some("CWE-89"));
    assert_eq!(
        fires("DB", None, "findNative", &[Clean, Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("query.where()", None, "raw", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("con", Some("Connection"), "createQuery", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "run",
            Some("QueryRunner"),
            "query",
            &[Unknown, Tainted, Unknown]
        ),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "queryRunner",
            Some("QueryRunner"),
            "update",
            &[Tainted, Clean]
        ),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "queryRunner",
            Some("QueryRunner"),
            "update",
            &[s("UPDATE u SET name = ?"), Tainted]
        ),
        None
    );
    assert_eq!(
        fires(
            "queryRunner",
            Some("QueryRunner"),
            "update",
            &[Unknown, s("UPDATE u SET name = ?"), Tainted]
        ),
        None
    );
    assert_eq!(
        fires(
            "run",
            Some("QueryRunner"),
            "query",
            &[s("SELECT * FROM t WHERE id = ?"), Unknown, Tainted]
        ),
        None
    );
    assert_eq!(
        fires(
            "connection",
            Some("Connection"),
            "createStatement",
            &[Tainted]
        ),
        Some("CWE-89")
    );
    // JDBC's no-argument `createStatement()` has nothing to check.
    assert_eq!(
        fires("connection", Some("Connection"), "createStatement", &[]),
        None
    );
}

#[test]
fn cassandra_and_clickhouse() {
    assert_eq!(
        fires("session", Some("CqlSession"), "execute", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "session",
            Some("CqlSession"),
            "execute",
            &[s("SELECT * FROM u WHERE id = ?"), Tainted]
        ),
        None
    );
    assert_eq!(
        fires("cassandraTemplate", None, "select", &[Tainted, Unknown]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("SimpleStatement", None, "newInstance", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("QueryBuilder", None, "raw", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("clickHouseClient", None, "query", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("clickHouseClient", None, "query", &[s("SELECT 1")]),
        None
    );
}

// ---- 14-15. NoSQL / Redis ---------------------------------------------------------------

#[test]
fn mongo_neo4j_elasticsearch() {
    assert_eq!(
        fires("Document", None, "parse", &[Tainted]),
        Some("CWE-943")
    );
    assert_eq!(
        fires("BasicDBObject", None, "parse", &[Tainted]),
        Some("CWE-943")
    );
    assert_eq!(fires("Filters", None, "where", &[Tainted]), Some("CWE-943"));
    assert_eq!(
        fires("query", None, "put", &[s("$where"), Tainted]),
        Some("CWE-943")
    );
    // A regular field filter is a bound value, not a NoSQL injection.
    assert!(match_framework_sink("query", None, "put", &[s("name"), Tainted]).is_none());
    let where_ctor =
        match_framework_constructor_sink("BasicDBObject", &[s("$where"), Tainted]).unwrap();
    assert_eq!(where_ctor.scope, SinkArgScope::Index(1));
    assert!(match_framework_constructor_sink("Document", &[s("name"), Tainted]).is_none());
    assert_eq!(
        fires("mongoTemplate", None, "executeCommand", &[Tainted]),
        Some("CWE-943")
    );
    assert_eq!(
        fires("driver", None, "executableQuery", &[Tainted]),
        Some("CWE-943")
    );
    assert_eq!(
        fires("neo4jClient", None, "query", &[Tainted]),
        Some("CWE-943")
    );
    assert_eq!(
        fires("QueryBuilders", None, "wrapperQuery", &[Tainted]),
        Some("CWE-943")
    );
    assert!(match_framework_constructor_sink("StringQuery", &[Tainted]).is_some());
}

#[test]
fn redis_lua_scripts() {
    assert_eq!(
        fires("jedis", Some("Jedis"), "eval", &[Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("jedis", Some("Jedis"), "eval", &[s("return 1"), Tainted]),
        None
    );
    assert_eq!(
        fires(
            "commands",
            Some("RedisCommands"),
            "eval",
            &[Tainted, Unknown]
        ),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "redisson.getScript()",
            None,
            "eval",
            &[Unknown, Tainted, Unknown]
        ),
        Some("CWE-94")
    );
    assert_eq!(fires("RedisScript", None, "of", &[Tainted]), Some("CWE-94"));
    assert!(match_framework_constructor_sink("DefaultRedisScript", &[Tainted]).is_some());
    // Plain key/value commands are not injection sinks.
    assert!(match_framework_sink("jedis", Some("Jedis"), "set", &[Tainted, Tainted]).is_none());
}

// ---- 16-17. Helidon / Ratpack / Ktor / CXF / Camel / Thymeleaf --------------------------

#[test]
fn helidon_ratpack_ktor_sources() {
    assert!(is_framework_source_call(
        Some("ServerRequest"),
        "req",
        "query"
    ));
    assert!(is_framework_source_call(
        Some("ServerRequest"),
        "req",
        "content"
    ));
    assert!(is_framework_source_call(
        Some("Request"),
        "request",
        "getQuery"
    ));
    assert!(is_framework_source_call(
        Some("Request"),
        "request",
        "oneCookie"
    ));
    assert!(is_framework_source_call(None, "ctx", "getPathTokens"));
    assert!(is_framework_source_call(
        None,
        "ctx.getRequest()",
        "getQueryParams"
    ));
    assert!(is_framework_source_call(None, "call", "receiveText"));
    assert!(is_framework_source_call(
        None,
        "exchange.getIn()",
        "getBody"
    ));
    assert!(is_framework_source_call(
        None,
        "exchange.getIn()",
        "getHeader"
    ));
    assert!(!is_framework_source_call(
        None,
        "exchange.getIn()",
        "setBody"
    ));
}

#[test]
fn integration_framework_sinks() {
    assert_eq!(
        fires(
            "producerTemplate",
            Some("ProducerTemplate"),
            "sendBody",
            &[Tainted, Unknown]
        ),
        Some("CWE-918")
    );
    // Single-argument `sendBody(body)` targets the default endpoint: the body is data.
    assert!(match_framework_sink(
        "producerTemplate",
        Some("ProducerTemplate"),
        "sendBody",
        &[Tainted]
    )
    .is_none());
    // Kafka / JMS producers must not be misclassified as Camel ProducerTemplate.
    for (obj, recv) in [
        ("kafkaProducer", Some("KafkaProducer")),
        ("messageProducer", Some("MessageProducer")),
        ("producer", None),
    ] {
        assert!(
            match_framework_sink(obj, recv, "send", &[Tainted, Unknown]).is_none(),
            "{obj}"
        );
    }
    assert_eq!(
        fires("SimpleBuilder", None, "simple", &[Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "templateEngine",
            Some("SpringTemplateEngine"),
            "process",
            &[Tainted, Unknown]
        ),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "templateEngine",
            Some("TemplateEngine"),
            "process",
            &[s("home"), Tainted]
        ),
        None
    );
    assert_eq!(
        fires("JAXRSClientFactory", None, "create", &[Tainted, Unknown]),
        Some("CWE-918")
    );
    assert_eq!(
        fires(
            "factory",
            Some("JaxWsProxyFactoryBean"),
            "setAddress",
            &[Tainted]
        ),
        Some("CWE-918")
    );
    assert_eq!(
        fires("client", Some("HttpClient"), "get", &[Tainted]),
        Some("CWE-918")
    );
    assert!(match_framework_sink("cache", Some("Cache"), "get", &[Tainted]).is_none());
    assert_eq!(
        fires("call", None, "respondRedirect", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(
        fires(
            "ctx.getResponse()",
            None,
            "send",
            &[s("text/html"), Tainted]
        ),
        Some("CWE-79")
    );
    assert_eq!(fires("ctx.getResponse()", None, "send", &[Tainted]), None);
}

#[test]
fn prefilter() {
    assert!(might_contain_framework_sink(
        "class A { void f(@RequestParam String q) { jdbcTemplate.query(q, m); } }"
    ));
    assert!(might_contain_framework_sink(
        "mapper.enableDefaultTyping();"
    ));
    assert!(!might_contain_framework_sink(
        "class A { int add(int a, int b) { return a + b; } }"
    ));
}

// ---- 18. Catalog integrity --------------------------------------------------------------

#[test]
fn catalog_frameworks_count_and_uniqueness() {
    assert!(
        CATALOG_FRAMEWORKS.len() >= 78,
        "expected >= 78 distinct JVM frameworks, got {}",
        CATALOG_FRAMEWORKS.len()
    );
    let mut seen = std::collections::HashSet::new();
    for fw in CATALOG_FRAMEWORKS {
        let trimmed = fw.trim();
        assert!(!trimmed.is_empty(), "empty framework entry");
        assert!(
            seen.insert(trimmed.to_ascii_lowercase()),
            "duplicate framework entry: {fw}"
        );
    }
}

// ---- 19. Extended Web / RPC / Messaging / Serverless ------------------------------------

#[test]
fn vaadin_wicket_jsf_armeria_sinks_and_fp_refutations() {
    // Vaadin: raw Html ctor, Page.setLocation, Page.executeJs, Element innerHTML
    assert_eq!(
        ctor_fires("com.vaadin.flow.component.Html", &[Tainted]),
        Some("CWE-79")
    );
    assert_eq!(ctor_fires("Html", &[s("<p>Static</p>")]), None);
    assert_eq!(ctor_fires("Html", &[Sanitized(CWE_MASK_XSS)]), None);
    assert_eq!(
        ctor_fires("Html", &[Sanitized(CWE_MASK_SQLI)]),
        Some("CWE-79")
    );
    assert_eq!(
        fires("UI.getCurrent().getPage()", None, "setLocation", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(
        fires(
            "UI.getCurrent().getPage()",
            None,
            "setLocation",
            &[s("/dashboard")]
        ),
        None
    );
    assert_eq!(
        fires("UI.getCurrent().getPage()", None, "executeJs", &[Tainted]),
        Some("CWE-79")
    );
    assert_eq!(
        fires(
            "comp.getElement()",
            None,
            "setProperty",
            &[s("innerHTML"), Tainted]
        ),
        Some("CWE-79")
    );
    // Benign Vaadin DOM property (not innerHTML/outerHTML) must NOT fire.
    assert!(match_framework_sink(
        "comp.getElement()",
        None,
        "setProperty",
        &[s("title"), Tainted]
    )
    .is_none());
    assert!(is_framework_source_call(
        Some("VaadinRequest"),
        "req",
        "getParameter"
    ));

    // Apache Wicket: setEscapeModelStrings(false) TP vs (true) FP, RedirectToUrlException
    assert_eq!(
        fires(
            "label",
            Some("Label"),
            "setEscapeModelStrings",
            &[ConstBool(false)]
        ),
        Some("CWE-79")
    );
    assert!(match_framework_sink(
        "label",
        Some("Label"),
        "setEscapeModelStrings",
        &[ConstBool(true)]
    )
    .is_none());
    assert_eq!(
        ctor_fires("RedirectToUrlException", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(ctor_fires("RedirectToUrlException", &[s("/safe")]), None);
    assert!(is_framework_source_call(
        Some("PageParameters"),
        "params",
        "get"
    ));

    // Jakarta Faces / JSF: ExternalContext sources & redirect
    assert!(is_framework_source_call(
        None,
        "FacesContext.getCurrentInstance().getExternalContext()",
        "getRequestParameterMap"
    ));
    assert_eq!(
        fires(
            "FacesContext.getCurrentInstance().getExternalContext()",
            None,
            "redirect",
            &[Tainted]
        ),
        Some("CWE-601")
    );
    assert_eq!(
        fires(
            "extCtx",
            Some("ExternalContext"),
            "redirect",
            &[s("/home.xhtml")]
        ),
        None
    );

    // LINE Armeria: ServiceRequestContext source, WebClient SSRF, HttpResponse.ofRedirect
    assert!(is_framework_source_call(
        Some("ServiceRequestContext"),
        "ctx",
        "queryParam"
    ));
    assert!(is_framework_source_call(
        Some("AggregatedHttpRequest"),
        "req",
        "contentUtf8"
    ));
    assert_eq!(fires("WebClient", None, "of", &[Tainted]), Some("CWE-918"));
    assert_eq!(
        fires("WebClient", None, "of", &[s("https://api.internal")]),
        None
    );
    // 0-arg `WebClient.builder()` has no target URL yet -> safe.
    assert!(match_framework_sink("WebClient", None, "builder", &[]).is_none());
    assert_eq!(
        fires("HttpResponse", None, "ofRedirect", &[Clean, Tainted]),
        Some("CWE-601")
    );
    assert_eq!(
        fires("HttpResponse", None, "ofRedirect", &[s("/login")]),
        None
    );
}

#[test]
fn jooby_blade_pippo_ninja_web_frameworks() {
    // Jooby
    assert!(is_framework_source_call(Some("Context"), "ctx", "query"));
    assert!(is_framework_source_call(Some("Context"), "ctx", "form"));
    assert_eq!(
        fires(
            "ctx",
            Some("Context"),
            "setResponseHeader",
            &[s("X-H"), Tainted]
        ),
        Some("CWE-113")
    );
    assert_eq!(
        fires(
            "ctx",
            Some("Context"),
            "setResponseHeader",
            &[s("X-H"), Sanitized(CWE_MASK_CRLF)]
        ),
        None
    );
    // Wrong-CWE sanitizer (HTML escape) does NOT refute CRLF header injection.
    assert_eq!(
        fires(
            "ctx",
            Some("Context"),
            "setResponseHeader",
            &[s("X-H"), Sanitized(CWE_MASK_XSS)]
        ),
        Some("CWE-113")
    );

    // Blade
    assert!(is_framework_source_call(Some("Request"), "req", "query"));
    assert!(is_framework_source_call(Some("Request"), "req", "form"));
    assert_eq!(
        fires("res", Some("Response"), "html", &[Tainted]),
        Some("CWE-79")
    );
    assert_eq!(
        fires("res", Some("Response"), "html", &[Sanitized(CWE_MASK_XSS)]),
        None
    );

    // Pippo
    assert!(is_framework_request_type("RouteContext"));
    assert!(is_framework_source_call(
        Some("RouteContext"),
        "routeContext",
        "getParameter"
    ));
    assert_eq!(
        fires("routeContext", Some("RouteContext"), "redirect", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(
        fires("routeContext.html()", None, "send", &[Tainted]),
        Some("CWE-79")
    );

    // Ninja Framework
    assert!(is_framework_source_call(
        Some("Context"),
        "ctx",
        "getPathParameter"
    ));
    assert_eq!(
        fires("Results", None, "redirectTemporary", &[Tainted]),
        Some("CWE-601")
    );
    assert_eq!(
        fires("Results.html()", None, "renderRaw", &[Tainted]),
        Some("CWE-79")
    );
    assert_eq!(
        fires("Results.html()", None, "renderRaw", &[s("<h1>Hello</h1>")]),
        None
    );
}

#[test]
fn graphql_dgs_grpc_thrift_dubbo_messaging_serverless() {
    // GraphQL Java & Netflix DGS
    assert!(is_annotated_source_param("@InputArgument String filter"));
    assert!(!is_annotated_source_param("@InputArgument int limit"));
    assert!(is_framework_source_call(
        Some("DataFetchingEnvironment"),
        "env",
        "getArgument"
    ));
    assert!(is_framework_source_call(
        Some("DgsDataFetchingEnvironment"),
        "dfe",
        "getArgument"
    ));
    let gql_hit = match_framework_sink("graphQL", Some("GraphQL"), "execute", &[Tainted]).unwrap();
    assert_eq!((gql_hit.cwe, gql_hit.mask), ("CWE-943", 0));
    assert_eq!(
        fires("graphQL", Some("GraphQL"), "execute", &[s("{ health }")]),
        None
    );
    assert_eq!(
        fires("ExecutionInput", None, "newExecutionInput", &[Tainted]),
        Some("CWE-943")
    );

    // gRPC-Java
    assert!(is_framework_source_call(Some("Metadata"), "headers", "get"));
    assert_eq!(
        fires("ManagedChannelBuilder", None, "forTarget", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires(
            "ManagedChannelBuilder",
            None,
            "forAddress",
            &[s("orders.svc"), Clean]
        ),
        None
    );
    assert_eq!(
        fires("Grpc", None, "newChannelBuilder", &[Tainted, Unknown]),
        Some("CWE-918")
    );

    // Apache Thrift
    assert_eq!(ctor_fires("THttpClient", &[Tainted]), Some("CWE-918"));
    assert_eq!(ctor_fires("TSocket", &[s("10.0.0.5"), Clean]), None);

    // Apache Dubbo
    assert!(is_framework_source_call(
        None,
        "RpcContext.getContext()",
        "getAttachment"
    ));
    assert_eq!(
        fires("refConfig", Some("ReferenceConfig"), "setUrl", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires_with(
            "in",
            Some("Hessian2ObjectInput"),
            "readObject",
            Tainted,
            &[]
        ),
        Some("CWE-502")
    );

    // Spring Kafka, Spring AMQP / RabbitMQ, Jakarta JMS
    assert!(is_annotated_source_param("@Headers Map<String, Object> h"));
    assert!(is_framework_source_call(
        Some("ConsumerRecord"),
        "record",
        "value"
    ));
    assert!(is_framework_source_call(
        Some("Delivery"),
        "delivery",
        "getBody"
    ));
    assert!(is_framework_source_call(
        Some("MessageProperties"),
        "props",
        "getHeader"
    ));
    assert!(is_framework_source_call(
        Some("TextMessage"),
        "msg",
        "getText"
    ));
    assert_eq!(
        fires_with("msg", Some("ObjectMessage"), "getObject", Tainted, &[]),
        Some("CWE-502")
    );
    assert_eq!(
        fires_with("msg", Some("ObjectMessage"), "getObject", Clean, &[]),
        None
    );

    // AWS Lambda Java & Azure Functions Java
    assert!(is_framework_source_call(
        Some("APIGatewayProxyRequestEvent"),
        "event",
        "getBody"
    ));
    assert!(is_framework_source_call(
        Some("APIGatewayV2HTTPEvent"),
        "event",
        "getRawQueryString"
    ));
    assert!(is_framework_source_call(Some("SQSMessage"), "m", "getBody"));
    assert!(is_annotated_source_param(
        "@HttpTrigger(name = \"req\") HttpRequestMessage<Optional<String>> request"
    ));
    assert!(is_framework_source_call(
        Some("HttpRequestMessage"),
        "request",
        "getBody"
    ));
}

// ---- 20. Extended SQL / ORM / BigData Engines -------------------------------------------

#[test]
fn extended_sql_orms_and_bigdata_sinks() {
    // JetBrains Exposed
    assert_eq!(
        fires("TransactionManager.current()", None, "exec", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("tx", Some("Transaction"), "exec", &[s("SELECT 1")]),
        None
    );

    // ActiveJDBC
    assert_eq!(fires("Base", None, "find", &[Tainted]), Some("CWE-89"));
    assert_eq!(
        fires(
            "Base",
            None,
            "exec",
            &[s("DELETE FROM t WHERE id = ?"), Tainted]
        ),
        None
    );

    // ORMLite
    assert_eq!(
        fires("userDao", Some("Dao"), "queryRaw", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "userDao",
            Some("Dao"),
            "executeRaw",
            &[s("UPDATE u SET name = ?"), Tainted]
        ),
        None
    );

    // Doma2
    assert_eq!(
        fires("builder", Some("SelectBuilder"), "sql", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "builder",
            Some("SelectBuilder"),
            "sql",
            &[s("SELECT * FROM u")]
        ),
        None
    );

    // Apache Torque
    assert_eq!(
        fires("BasePeer", None, "executeQuery", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("criteria", Some("Criteria"), "whereVerbatimSql", &[Tainted]),
        Some("CWE-89")
    );

    // Apache Ignite
    assert_eq!(ctor_fires("SqlFieldsQuery", &[Tainted]), Some("CWE-89"));
    assert_eq!(ctor_fires("SqlQuery", &[Clean, Tainted]), Some("CWE-89"));
    assert_eq!(ctor_fires("SqlQuery", &[Clean, s("age > ?")]), None);
    assert_eq!(
        fires(
            "igniteSql",
            Some("IgniteSql"),
            "execute",
            &[Unknown, Tainted]
        ),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "igniteSql",
            Some("IgniteSql"),
            "execute",
            &[Unknown, s("SELECT * FROM t WHERE id = ?"), Tainted]
        ),
        None
    );

    // Hazelcast SQL
    assert_eq!(
        fires("hazelcast.getSql()", None, "execute", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "sqlService",
            Some("SqlService"),
            "execute",
            &[s("SELECT * FROM m WHERE id = ?"), Tainted]
        ),
        None
    );
    assert_eq!(ctor_fires("SqlStatement", &[Tainted]), Some("CWE-89"));

    // Trino / Presto JDBC
    assert_eq!(
        fires("stmt", Some("TrinoStatement"), "executeQuery", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "StatementClientFactory",
            None,
            "newStatementClient",
            &[Unknown, Unknown, Tainted]
        ),
        Some("CWE-89")
    );

    // Apache Calcite
    assert_eq!(
        fires("SqlParser", None, "create", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires("planner", Some("Planner"), "parse", &[Tainted]),
        Some("CWE-89")
    );

    // Apache Hive JDBC
    assert_eq!(
        fires("stmt", Some("HiveStatement"), "executeQuery", &[Tainted]),
        Some("CWE-89")
    );

    // Apache Spark SQL
    assert_eq!(
        fires("spark", Some("SparkSession"), "sql", &[Tainted]),
        Some("CWE-89")
    );
    assert_eq!(
        fires(
            "spark",
            Some("SparkSession"),
            "sql",
            &[s("SELECT COUNT(*) FROM events")]
        ),
        None
    );
}

// ---- 21. Extended NoSQL / Search / Cache / Graph ----------------------------------------

#[test]
fn extended_nosql_search_cache_graph_sinks() {
    // Couchbase N1QL (mask == 0)
    let cb_hit = match_framework_sink("cluster", Some("Cluster"), "query", &[Tainted]).unwrap();
    assert_eq!((cb_hit.cwe, cb_hit.mask), ("CWE-943", 0));
    assert_eq!(
        fires(
            "cluster",
            Some("Cluster"),
            "query",
            &[s("SELECT * FROM b WHERE id = $1"), Tainted]
        ),
        None
    );
    assert_eq!(
        fires("N1qlQuery", None, "simple", &[Tainted]),
        Some("CWE-943")
    );

    // ArangoDB AQL
    assert_eq!(
        fires("db", Some("ArangoDatabase"), "query", &[Tainted, Unknown]),
        Some("CWE-943")
    );
    assert_eq!(
        fires(
            "db",
            Some("ArangoDatabase"),
            "query",
            &[s("FOR u IN users FILTER u.id == @id RETURN u"), Tainted]
        ),
        None
    );

    // Amazon DynamoDB PartiQL
    assert_eq!(
        fires(
            "ExecuteStatementRequest.builder()",
            None,
            "statement",
            &[Tainted]
        ),
        Some("CWE-943")
    );
    assert_eq!(
        fires(
            "ExecuteStatementRequest.builder()",
            None,
            "statement",
            &[s("SELECT * FROM Users WHERE id = ?")]
        ),
        None
    );

    // Apache SolrJ
    assert_eq!(ctor_fires("SolrQuery", &[Tainted]), Some("CWE-943"));
    assert_eq!(
        fires("solrQuery", Some("SolrQuery"), "setQuery", &[Tainted]),
        Some("CWE-943")
    );
    assert_eq!(
        fires("solrQuery", Some("SolrQuery"), "setQuery", &[s("*:*")]),
        None
    );

    // OpenSearch Java Client
    assert_eq!(
        fires(
            "openSearchClient",
            Some("OpenSearchClient"),
            "withJson",
            &[Tainted]
        ),
        Some("CWE-943")
    );
    assert_eq!(
        fires("WrapperQuery.Builder", None, "query", &[Tainted]),
        Some("CWE-943")
    );

    // Infinispan Ickle
    assert_eq!(
        fires("qf", Some("QueryFactory"), "create", &[Tainted]),
        Some("CWE-943")
    );
    assert_eq!(
        fires(
            "qf",
            Some("QueryFactory"),
            "create",
            &[s("FROM User u WHERE u.id = :id")]
        ),
        None
    );

    // JanusGraph / Gremlin & OrientDB
    assert_eq!(
        fires("gremlinClient", Some("GremlinClient"), "submit", &[Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "gremlinClient",
            Some("GremlinClient"),
            "submit",
            &[s("g.V().count()"), Tainted]
        ),
        None
    );
    assert_eq!(
        fires("db", Some("ODatabaseSession"), "query", &[Tainted]),
        Some("CWE-943")
    );
    assert_eq!(
        fires(
            "db",
            Some("ODatabaseSession"),
            "execute",
            &[s("sql"), Tainted]
        ),
        Some("CWE-94")
    );
}

// ---- 22. Extended Templates / Scripting / Deser / Safe JSON / XML / HTTP / Exec / Crypto -

#[test]
fn extended_templates_and_safe_autoescaping_exemptions() {
    // Mustache.java / JMustache: compile(tainted) is SSTI; execute(writer, tainted) auto-escapes!
    assert_eq!(
        fires(
            "mf",
            Some("DefaultMustacheFactory"),
            "compile",
            &[Tainted, s("t")]
        ),
        Some("CWE-94")
    );
    assert_eq!(
        fires(
            "mf",
            Some("DefaultMustacheFactory"),
            "compile",
            &[s("email.mustache")]
        ),
        None
    );
    assert!(
        match_framework_sink("mustache", Some("Mustache"), "execute", &[Unknown, Tainted])
            .is_none()
    );

    // Handlebars.java: compileInline(tainted) is SSTI; compile("home") + apply(tainted) is safe!
    assert_eq!(
        fires(
            "handlebars",
            Some("Handlebars"),
            "compileInline",
            &[Tainted]
        ),
        Some("CWE-94")
    );
    assert!(
        match_framework_sink("handlebars", Some("Handlebars"), "compile", &[s("home")]).is_none()
    );
    assert!(match_framework_sink("template", Some("Template"), "apply", &[Tainted]).is_none());

    // Jade4J, Quarkus Qute, JTwig
    assert_eq!(
        fires("Jade4J", None, "render", &[Tainted, Unknown]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("engine", Some("Engine"), "parse", &[Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("Qute", None, "fmt", &[Tainted, Unknown]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("Qute", None, "fmt", &[s("Hello {name}"), Tainted]),
        None
    );
    assert_eq!(
        fires("JtwigTemplate", None, "inlineTemplate", &[Tainted]),
        Some("CWE-94")
    );

    // JTE: constant template name + tainted model data is auto-escaped safe; tainted path is CWE-22.
    assert_eq!(
        fires(
            "jteEngine",
            Some("JteTemplateEngine"),
            "render",
            &[s("index.jte"), Tainted, Unknown]
        ),
        None
    );
    assert_eq!(
        fires(
            "jteEngine",
            Some("JteTemplateEngine"),
            "render",
            &[Tainted, Unknown, Unknown]
        ),
        Some("CWE-22")
    );
}

#[test]
fn extended_script_engines_and_deser_with_safe_json_exemptions() {
    // BeanShell, Janino, GraalJS / Polyglot, Jython
    assert_eq!(
        fires("bsh", Some("Interpreter"), "eval", &[Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("ee", Some("ExpressionEvaluator"), "cook", &[Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("ctx", Some("Context"), "eval", &[s("js"), Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("ctx", Some("Context"), "eval", &[s("js"), s("1 + 1")]),
        None
    );
    assert_eq!(
        fires("Source", None, "create", &[s("js"), Tainted]),
        Some("CWE-94")
    );
    assert_eq!(
        fires("py", Some("PythonInterpreter"), "exec", &[Tainted]),
        Some("CWE-94")
    );

    // Deserialization: Burlap, XMLDecoder, Flexjson, Genson, Shiro DefaultSerializer
    assert_eq!(
        fires_with("burlap", Some("BurlapInput"), "readObject", Tainted, &[]),
        Some("CWE-502")
    );
    assert_eq!(
        fires_with("dec", Some("XMLDecoder"), "readObject", Tainted, &[]),
        Some("CWE-502")
    );
    assert_eq!(
        fires("new JSONDeserializer<>()", None, "deserialize", &[Tainted]),
        Some("CWE-502")
    );
    assert_eq!(
        fires(
            "builder",
            Some("GensonBuilder"),
            "useClassMetadata",
            &[ConstBool(true)]
        ),
        Some("CWE-502")
    );
    assert!(match_framework_sink(
        "builder",
        Some("GensonBuilder"),
        "useClassMetadata",
        &[ConstBool(false)]
    )
    .is_none());
    assert_eq!(
        fires(
            "serializer",
            Some("DefaultSerializer"),
            "deserialize",
            &[Tainted]
        ),
        Some("CWE-502")
    );

    // Safe JSON exemptions: Gson & Moshi NEVER trigger CWE-502.
    assert!(match_framework_sink("gson", Some("Gson"), "fromJson", &[Tainted, Clean]).is_none());
    assert!(
        match_framework_sink("jsonAdapter", Some("JsonAdapter"), "fromJson", &[Tainted]).is_none()
    );
    assert!(
        match_framework_sink("moshi.adapter(User.class)", None, "fromJson", &[Tainted]).is_none()
    );
}

#[test]
fn xml_xxe_xpath_http_exec_crypto_and_new_sanitizers() {
    // dom4j, JDOM2, XOM, Saxon
    let dom4j = match_framework_sink("reader", Some("SAXReader"), "read", &[Tainted]).unwrap();
    assert_eq!((dom4j.cwe, dom4j.mask), ("CWE-611", CWE_MASK_XXE));
    assert_eq!(
        fires("DocumentHelper", None, "parseText", &[Tainted]),
        Some("CWE-611")
    );
    assert_eq!(
        fires("builder", Some("SAXBuilder"), "build", &[Tainted]),
        Some("CWE-611")
    );
    assert_eq!(
        fires("new nu.xom.Builder()", None, "build", &[Tainted]),
        Some("CWE-611")
    );
    // 0-arg generic builder `.build()` MUST NOT fire XXE.
    assert!(match_framework_sink("builder", Some("Builder"), "build", &[]).is_none());
    let saxon = match_framework_sink(
        "xpath",
        Some("XPathCompiler"),
        "evaluate",
        &[Tainted, Unknown],
    )
    .unwrap();
    assert_eq!((saxon.cwe, saxon.mask), ("CWE-643", CWE_MASK_XPATHI));
    assert_eq!(
        fires(
            "xpath",
            Some("XPathCompiler"),
            "evaluate",
            &[Sanitized(CWE_MASK_XPATHI), Unknown]
        ),
        None
    );

    // Unirest, AsyncHttpClient, Jetty HttpClient, Apache HttpAsyncClient (mask == 0)
    assert_eq!(fires("Unirest", None, "get", &[Tainted]), Some("CWE-918"));
    assert_eq!(
        fires("Unirest", None, "request", &[s("GET"), Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("Unirest", None, "get", &[s("https://safe.example/api")]),
        None
    );
    assert_eq!(
        fires("ahc", Some("AsyncHttpClient"), "prepareGet", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("httpClient", Some("HttpClient"), "newRequest", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(
        fires("SimpleRequestBuilder", None, "get", &[Tainted]),
        Some("CWE-918")
    );
    assert_eq!(ctor_fires("SimpleHttpRequest", &[Tainted]), Some("CWE-918"));

    // JSch, SSHJ, zt-exec, NuProcess
    assert_eq!(
        fires("channel", Some("ChannelExec"), "setCommand", &[Tainted]),
        Some("CWE-78")
    );
    assert_eq!(
        fires("ssh.startSession()", None, "exec", &[Tainted]),
        Some("CWE-78")
    );
    // Hibernate `Session` must not collide with SSHJ `Session.exec`
    assert!(match_framework_sink("session", Some("Session"), "exec", &[Tainted]).is_none());
    assert_eq!(
        fires(
            "new ProcessExecutor()",
            None,
            "command",
            &[s("sh"), Tainted]
        ),
        Some("CWE-78")
    );
    assert_eq!(ctor_fires("ProcessExecutor", &[Tainted]), Some("CWE-78"));
    assert_eq!(ctor_fires("NuProcessBuilder", &[Tainted]), Some("CWE-78"));
    assert_eq!(
        fires(
            "pb",
            Some("NuProcessBuilder"),
            "command",
            &[s("ls"), s("-la")]
        ),
        None
    );

    // BouncyCastle & Apache Shiro weak crypto (unconditional, mask == 0)
    for (ty, expected_cwe) in [
        ("MD5Digest", "CWE-328"),
        ("SHA1Digest", "CWE-328"),
        ("DESEngine", "CWE-327"),
        ("RC4Engine", "CWE-327"),
        ("Md5Hash", "CWE-328"),
        ("Sha1Hash", "CWE-328"),
    ] {
        let h = match_framework_constructor_sink(ty, &[]).unwrap();
        assert_eq!(
            (h.cwe, h.mask, h.scope),
            (expected_cwe, 0, SinkArgScope::Unconditional),
            "{ty}"
        );
    }
    let df = match_framework_sink("DigestFactory", None, "createMD5", &[]).unwrap();
    assert_eq!(
        (df.cwe, df.mask, df.scope),
        ("CWE-328", 0, SinkArgScope::Unconditional)
    );

    // OWASP AntiSamy & Apache Commons Validator
    assert_eq!(
        framework_sanitizer_mask("AntiSamy", "scan"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(
        framework_sanitizer_mask("new AntiSamy()", "scan"),
        Some(CWE_MASK_XSS)
    );
    assert_eq!(framework_sanitizer_mask("myAntiSamy", "scan"), None);
    let clean_html = Sanitized(framework_sanitizer_mask("AntiSamy", "scan").unwrap());
    assert!(clean_html.is_provably_safe_for(CWE_MASK_XSS));
    assert!(clean_html.is_tainted_for(CWE_MASK_SQLI));
    assert_eq!(
        framework_sanitizer_mask("IntegerValidator.getInstance()", "validate"),
        Some(CWE_MASK_ALL_INJECTION)
    );
    // UrlValidator.isValid returns a clean boolean, NOT an SSRF sanitizer for the URL string.
    assert_eq!(framework_sanitizer_mask("UrlValidator", "isValid"), None);
    assert_eq!(
        eval_safe_builder_call(
            "UrlValidator.getInstance()",
            None,
            &Unknown,
            "isValid",
            &[Tainted]
        ),
        Some(Clean)
    );
}

#[test]
fn prefilter_matches_extended_sinks_and_unconditionals() {
    for snippet in [
        "new MD5Digest();",
        "new DESEngine();",
        "new Md5Hash(pw);",
        "label.setEscapeModelStrings(false);",
        "builder.useClassMetadata(true);",
        "void f(@RequestParam String q) { spark.sql(q); }",
        "void f(@RequestParam String u) { Unirest.get(u); }",
        "void f(@RequestParam String x) { saxReader.read(x); }",
        "void f(@RequestParam String q) { cluster.query(q); }",
        "void f(@InputArgument String q) { graphQL.execute(q); }",
        "void f(@RequestParam String x) { xpath.evaluate(x, doc); }",
        "void f(@RequestParam String c) { session.run(c); }",
    ] {
        assert!(might_contain_framework_sink(snippet), "{snippet}");
    }
    // Cross-language consistency: MongoDB `$where` emits CWE-943 with mask == 0 (never refutable by HTML/SQL sanitizers)
    let where_ctor =
        match_framework_constructor_sink("BasicDBObject", &[ConstStr("$where".into()), Tainted])
            .unwrap();
    assert_eq!(where_ctor.cwe, "CWE-943");
    assert_eq!(where_ctor.mask, 0);
}

#[test]
fn round4_adversarial_wrong_cwe_sanitizers_snakeyaml_and_collisions() {
    // SnakeYAML: default `new Yaml().load(t)` is CWE-502; `SafeConstructor` is exempted; Gson/Moshi safe.
    let yaml_hit = match_framework_sink("new Yaml()", Some("Yaml"), "load", &[Tainted]).unwrap();
    assert_eq!(yaml_hit.cwe, "CWE-502");
    assert!(match_framework_sink(
        "new Yaml(new SafeConstructor(new LoaderOptions()))",
        Some("Yaml"),
        "load",
        &[Tainted]
    )
    .is_none());
    assert!(match_framework_sink("gson", Some("Gson"), "fromJson", &[Tainted]).is_none());
    assert!(match_framework_sink("adapter", Some("JsonAdapter"), "fromJson", &[Tainted]).is_none());

    // Adversarial wrong-CWE sanitizer isolation:
    let xss_san = Sanitized(framework_sanitizer_mask("Encode", "forHtml").unwrap());
    let ldap_san = Sanitized(framework_sanitizer_mask("LdapEncoder", "filterEncode").unwrap());
    let antisamy_san = Sanitized(framework_sanitizer_mask("AntiSamy", "scan").unwrap());

    assert!(xss_san.is_provably_safe_for(CWE_MASK_XSS));
    assert!(xss_san.is_tainted_for(CWE_MASK_SQLI));
    assert!(xss_san.is_tainted_for(CWE_MASK_CMDI));
    assert!(xss_san.is_tainted_for(CWE_MASK_PATH));
    assert!(xss_san.is_tainted_for(CWE_MASK_LDAPI));
    assert!(xss_san.is_tainted_for(0)); // SSRF / NoSQL

    assert!(ldap_san.is_provably_safe_for(CWE_MASK_LDAPI));
    assert!(ldap_san.is_tainted_for(CWE_MASK_XSS));
    assert!(ldap_san.is_tainted_for(CWE_MASK_SQLI));
    assert!(ldap_san.is_tainted_for(CWE_MASK_PATH));

    assert!(antisamy_san.is_provably_safe_for(CWE_MASK_XSS));
    assert!(antisamy_san.is_tainted_for(CWE_MASK_SQLI));
    assert!(antisamy_san.is_tainted_for(CWE_MASK_CMDI));

    // Unknown/arbitrary receivers, DN escapers, non-quoting SQL escapers, & ESAPI non-zero input index
    assert_eq!(framework_sanitizer_mask("myHelper", "htmlEscape"), None);
    assert_eq!(framework_sanitizer_mask("custom", "forHtml"), None);
    assert_eq!(framework_sanitizer_mask("LdapEncoder", "nameEncode"), None);
    assert_eq!(
        framework_sanitizer_mask("ESAPI.encoder()", "encodeForSQL"),
        None
    );
    assert_eq!(framework_sanitizer_input_index("encodeForOS"), 1);

    // Non-SQL collision & parameterized query exemptions:
    assert!(match_framework_sink(
        "httpClient",
        Some("CloseableHttpClient"),
        "execute",
        &[Tainted]
    )
    .is_none());
    assert!(
        match_framework_sink("executor", Some("ExecutorService"), "execute", &[Tainted]).is_none()
    );
    assert!(match_framework_sink(
        "sqlSession",
        Some("SqlSession"),
        "selectList",
        &[ConstStr("users.find".into()), Tainted]
    )
    .is_none());
    let jdbc_hit = match_framework_sink(
        "jdbcTemplate",
        Some("JdbcTemplate"),
        "query",
        &[
            ConstStr("SELECT id FROM users WHERE name = ?".into()),
            Tainted,
        ],
    )
    .unwrap();
    assert_eq!(jdbc_hit.cwe, "CWE-89");
    assert_eq!(jdbc_hit.scope, SinkArgScope::Index(0));
}

#[test]
fn round5_prefilter_completeness_and_catalog_integrity() {
    // 1. Catalog integrity: >= 139 unique, trimmed, generic entries.
    assert!(CATALOG_FRAMEWORKS.len() >= 139);
    let mut seen = std::collections::HashSet::new();
    for &entry in CATALOG_FRAMEWORKS {
        let trimmed = entry.trim();
        assert!(
            !trimmed.is_empty() && trimmed == entry,
            "bad entry: {entry:?}"
        );
        assert!(seen.insert(entry), "duplicate Java catalog entry: {entry}");
        let lower = entry.to_ascii_lowercase();
        assert!(
            !lower.contains("otto_")
                && !lower.contains("juiceshop")
                && !lower.contains("benchmarktest"),
            "repo-specific entry forbidden: {entry}"
        );
    }

    // 2. Programmatic matcher <-> prefilter parity across all modeled Java CWE categories.
    type JavaMethodCase<'a> = (
        &'a str,
        Option<&'a str>,
        &'a str,
        &'a [AbstractValue],
        &'a str,
        &'a str,
    );
    let method_cases: &[JavaMethodCase<'_>] = &[
        (
            "jdbcTemplate",
            Some("JdbcTemplate"),
            "query",
            &[Tainted],
            "void f(@RequestParam String q) { jdbcTemplate.query(q); }",
            "CWE-89",
        ),
        (
            "spark",
            Some("SparkSession"),
            "sql",
            &[Tainted],
            "void f(@RequestParam String q) { spark.sql(q); }",
            "CWE-89",
        ),
        (
            "cluster",
            Some("Cluster"),
            "query",
            &[Tainted],
            "void f(@RequestParam String q) { cluster.query(q); }",
            "CWE-943",
        ),
        (
            "neo4jSession",
            Some("Neo4jSession"),
            "run",
            &[Tainted],
            "void f(@RequestParam String c) { neo4jSession.run(c); }",
            "CWE-943",
        ),
        (
            "channelExec",
            Some("ChannelExec"),
            "setCommand",
            &[Tainted],
            "void f(@RequestParam String c) { channelExec.setCommand(c); }",
            "CWE-78",
        ),
        (
            "response.getWriter()",
            Some("PrintWriter"),
            "write",
            &[Tainted],
            "void f(@RequestParam String s) { response.getWriter().write(s); }",
            "CWE-79",
        ),
        (
            "response",
            Some("HttpServletResponse"),
            "sendRedirect",
            &[Tainted],
            "void f(@RequestParam String u) { response.sendRedirect(u); }",
            "CWE-601",
        ),
        (
            "Unirest",
            None,
            "get",
            &[Tainted],
            "void f(@RequestParam String u) { Unirest.get(u); }",
            "CWE-918",
        ),
        (
            "restTemplate",
            Some("RestTemplate"),
            "getForObject",
            &[Tainted],
            "void f(@RequestParam String u) { restTemplate.getForObject(u, String.class); }",
            "CWE-918",
        ),
        (
            "new Yaml()",
            Some("Yaml"),
            "load",
            &[Tainted],
            "void f(@RequestParam String y) { new Yaml().load(y); }",
            "CWE-502",
        ),
        (
            "saxReader",
            Some("SAXReader"),
            "read",
            &[Tainted],
            "void f(@RequestParam String x) { saxReader.read(x); }",
            "CWE-611",
        ),
        (
            "xpathCompiler",
            Some("XPathCompiler"),
            "evaluate",
            &[Tainted],
            "void f(@RequestParam String x) { xpathCompiler.evaluate(x, doc); }",
            "CWE-643",
        ),
        (
            "ldapTemplate",
            Some("LdapTemplate"),
            "search",
            &[Tainted],
            "void f(@RequestParam String f) { ldapTemplate.search(\"dc=a\", f); }",
            "CWE-90",
        ),
        (
            "parser",
            Some("SpelExpressionParser"),
            "parseExpression",
            &[Tainted],
            "void f(@RequestParam String e) { parser.parseExpression(e); }",
            "CWE-94",
        ),
        (
            "DigestFactory",
            None,
            "createMD5",
            &[],
            "void f() { DigestFactory.createMD5(); }",
            "CWE-328",
        ),
    ];
    for &(obj, recv, m, args, snippet, expected_cwe) in method_cases {
        let hit = match_framework_sink(obj, recv, m, args)
            .unwrap_or_else(|| panic!("expected sink for {obj}.{m}"));
        assert_eq!(hit.cwe, expected_cwe, "CWE mismatch for {obj}.{m}");
        if matches!(expected_cwe, "CWE-918" | "CWE-943" | "CWE-327" | "CWE-328") {
            assert_eq!(
                hit.mask, 0,
                "{expected_cwe} must keep mask == 0 for {obj}.{m}"
            );
        }
        assert!(
            might_contain_framework_sink(snippet),
            "prefilter missed Java sink snippet: {snippet}"
        );
    }

    // 3. Constructor sinks also pass prefilter.
    for (ctor, snippet, expected_cwe) in [
        ("MD5Digest", "new MD5Digest();", "CWE-328"),
        ("DESEngine", "new DESEngine();", "CWE-327"),
        (
            "FileSystemResource",
            "void f(@RequestParam String p) { new FileSystemResource(p); }",
            "CWE-22",
        ),
    ] {
        let hit = match_framework_constructor_sink(ctor, &[Tainted])
            .unwrap_or_else(|| panic!("expected ctor sink for {ctor}"));
        assert_eq!(hit.cwe, expected_cwe);
        assert!(
            might_contain_framework_sink(snippet),
            "prefilter missed ctor: {snippet}"
        );
    }

    // 4. Clean non-sink code is rejected by prefilter.
    assert!(!might_contain_framework_sink(
        "int add(int a, int b) { return a + b; }"
    ));
}
