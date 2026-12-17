//! Web, HTTP client (SSRF), integration (Camel/CXF/gRPC/Dubbo/Thrift), redirect, XSS,
//! HTTP header/session, and file/resource path sinks for Java frameworks.

use super::sanitizers::is_exact_class_receiver;
use super::{hit, Call, CODE_MSG, PATH_MSG, REDIRECT_MSG, SSRF_MSG, XSS_MSG};
use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{contains_any, FrameworkSinkHit, SinkArgScope};

/// Dispatches integration, redirect, XSS, header/session, and path method sinks.
/// (SSRF runs earlier via [`match_ssrf_sink`] so `RestTemplate.execute` never hits SQL.)
pub(super) fn match_web_other_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    match_integration_sink(c)
        .or_else(|| match_redirect_sink(c))
        .or_else(|| match_xss_sink(c))
        .or_else(|| match_header_session_sink(c))
        .or_else(|| match_path_sink(c))
}

/// Web, HTTP client, RPC, and Spring resource constructors.
pub(super) fn match_web_constructor_sink(
    simple: &str,
    _args: &[AbstractValue],
) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index};
    match simple {
        "HttpGet" | "HttpPost" | "HttpPut" | "HttpDelete" | "HttpPatch" | "HttpHead"
        | "HttpOptions" | "HttpTrace" | "SimpleHttpRequest" => hit(
            "CWE-918",
            "otto.verifier.java.apache-httpclient-ssrf",
            "Tainted URL reaches an Apache HttpClient request constructor.",
            Index(0),
        ),
        "UrlResource" => hit(
            "CWE-918",
            "otto.verifier.java.spring-urlresource-ssrf",
            "Tainted URL reaches a Spring UrlResource.",
            All,
        ),
        // Apache Thrift outbound transport constructors
        "THttpClient" | "TSocket" => hit(
            "CWE-918",
            "otto.verifier.java.thrift-ssrf",
            SSRF_MSG,
            Index(0),
        ),
        "RedirectView" => hit(
            "CWE-601",
            "otto.verifier.java.spring-redirectview",
            "Tainted URL reaches a Spring RedirectView.",
            Index(0),
        ),
        // Apache Wicket redirect exception
        "RedirectToUrlException" => hit(
            "CWE-601",
            "otto.verifier.java.wicket-redirect",
            REDIRECT_MSG,
            Index(0),
        ),
        // Vaadin raw HTML component `new Html(tainted)`
        "Html" => hit("CWE-79", "otto.verifier.java.vaadin-xss", XSS_MSG, Index(0)),
        "FileSystemResource" | "PathResource" => hit(
            "CWE-22",
            "otto.verifier.java.spring-resource-path",
            "Tainted path reaches a Spring file-system Resource.",
            Index(0),
        ),
        _ => None,
    }
}

const REST_TEMPLATE_METHODS: &[&str] = &[
    "getForObject",
    "getForEntity",
    "postForObject",
    "postForEntity",
    "postForLocation",
    "exchange",
    "execute",
    "put",
    "delete",
    "headForHeaders",
    "optionsForAllow",
    "patchForObject",
];

const HTTP_VERB_FACTORIES: &[&str] = &[
    "get", "post", "put", "delete", "head", "patch", "options", "trace", "Get", "Post", "Put",
    "Delete", "Head", "Patch", "Options", "Trace", "GET", "POST", "PUT", "DELETE", "HEAD", "PATCH",
    "OPTIONS",
];

pub(super) fn match_ssrf_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index, Last, Receiver};
    const RULE: &str = "otto.verifier.java.ssrf";
    // Spring RestTemplate (its `execute` is HTTP, never SQL). Use `All` so URI template
    // variable arguments (`rest.getForObject("http://{h}/x", String.class, h)`) are checked.
    if (c.recv_is(&["RestTemplate", "RestOperations", "TestRestTemplate"])
        || c.low.contains("resttemplate"))
        && c.m_in(REST_TEMPLATE_METHODS)
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.spring-resttemplate-ssrf",
            SSRF_MSG,
            All,
        );
    }
    // Spring WebClient / RestClient, java.net.http builders: `.uri(template, vars...)`
    if c.m == "uri"
        && (c.low_has(&["webclient", "restclient", "httprequest", "client"])
            || c.recv.is_some_and(|r| r.ends_with("UriSpec")))
    {
        return hit("CWE-918", RULE, SSRF_MSG, All);
    }
    if c.m == "create" && matches!(c.obj, "WebClient" | "RestClient" | "HttpClient") {
        return hit("CWE-918", RULE, SSRF_MSG, All);
    }
    if c.m_in(&["baseUrl", "baseUri"])
        && (c.low.contains("builder") || c.recv.is_some_and(|r| r.ends_with("Builder")))
    {
        return hit("CWE-918", RULE, SSRF_MSG, All);
    }
    // java.net.http `HttpRequest.newBuilder(uri)`, Micronaut `HttpRequest.GET(uri)`
    if c.obj == "HttpRequest" && (c.m == "newBuilder" || c.m_in(HTTP_VERB_FACTORIES)) {
        return hit("CWE-918", RULE, SSRF_MSG, Index(0));
    }
    // Feign `Feign.builder().target(Api.class, url)`
    if c.m == "target" && c.obj.contains("Feign") {
        return hit("CWE-918", RULE, SSRF_MSG, Last);
    }
    // JAX-RS / Jersey / RESTEasy / Dropwizard JerseyClient `client.target(url)`
    if c.m == "target"
        && (c.recv_is(&["Client", "JerseyClient", "ResteasyClient"]) || c.low.contains("client"))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.jaxrs-client-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // Micronaut HttpClient
    if c.m_in(&[
        "retrieve",
        "exchange",
        "jsonStream",
        "dataStream",
        "exchangeStream",
        "eventStream",
    ]) && (c.recv_has("HttpClient") || c.low.contains("client"))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.micronaut-client-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // java.net.URL `new URL(url).openConnection()` (the URL receiver carries the taint)
    if c.m_in(&["openConnection", "openStream"])
        && (c.recv_is(&["URL"]) || c.obj.contains("new URL(") || c.obj.contains("toURL()"))
    {
        return hit("CWE-918", RULE, SSRF_MSG, Receiver);
    }
    match_http_library_ssrf(c).or_else(|| match_extended_ssrf_sink(c))
}

fn match_http_library_ssrf(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    // Play WSClient `ws.url(url)`
    if c.m == "url"
        && (c.recv_is(&["WSClient", "StandaloneWSClient", "AhcWSClient"])
            || c.low == "ws"
            || c.low.ends_with("wsclient"))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.play-ws-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // OkHttp `new Request.Builder().url(url)`, `HttpUrl.parse(url)`
    if c.m == "url" && (c.obj.contains("Request.Builder") || c.recv_is(&["Builder"])) {
        return hit(
            "CWE-918",
            "otto.verifier.java.okhttp-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    if c.obj == "HttpUrl" && c.m_in(&["parse", "get"]) {
        return hit(
            "CWE-918",
            "otto.verifier.java.okhttp-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // Apache HttpClient 5 fluent `Request.get(url)` and request builders
    // (including HttpAsyncClient `SimpleRequestBuilder.get(url)`)
    if (c.obj == "Request" || c.obj.ends_with("RequestBuilder") || c.obj == "RequestEntity")
        && c.m_in(HTTP_VERB_FACTORIES)
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.apache-httpclient-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("SimpleRequestBuilder") && c.m == "create" {
        return hit(
            "CWE-918",
            "otto.verifier.java.apache-httpasyncclient-ssrf",
            SSRF_MSG,
            Index(1),
        );
    }
    if c.m == "setUri" && (c.recv_has("Request") || c.low_has(&["request", "builder"])) {
        return hit(
            "CWE-918",
            "otto.verifier.java.apache-httpclient-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // Vert.x WebClient absolute-URL requests
    if c.m_in(&[
        "getAbs",
        "postAbs",
        "putAbs",
        "deleteAbs",
        "headAbs",
        "patchAbs",
    ]) {
        return hit(
            "CWE-918",
            "otto.verifier.java.vertx-webclient-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    if c.m == "requestAbs" {
        return hit(
            "CWE-918",
            "otto.verifier.java.vertx-webclient-ssrf",
            SSRF_MSG,
            Index(1),
        );
    }
    None
}

/// Extended HTTP & RPC outbound clients: Unirest, AsyncHttpClient, Jetty HttpClient,
/// LINE Armeria WebClient, gRPC-Java ManagedChannelBuilder, Apache Dubbo ReferenceConfig.
fn match_extended_ssrf_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    // Unirest `Unirest.get(url)` / `Unirest.request(method, url)`
    if is_exact_class_receiver(c.obj, "Unirest") {
        if c.m_in(&["get", "post", "put", "delete", "patch", "head", "options"]) {
            return hit(
                "CWE-918",
                "otto.verifier.java.unirest-ssrf",
                SSRF_MSG,
                Index(0),
            );
        }
        if c.m == "request" {
            return hit(
                "CWE-918",
                "otto.verifier.java.unirest-ssrf",
                SSRF_MSG,
                Index(1),
            );
        }
    }
    // AsyncHttpClient `ahc.prepareGet(url)`
    if c.m_in(&[
        "prepareGet",
        "preparePost",
        "preparePut",
        "prepareDelete",
        "prepareHead",
        "preparePatch",
        "prepareOptions",
        "prepareRequest",
    ]) && (c.recv_has("AsyncHttpClient")
        || c.recv_is(&["BoundRequestBuilder"])
        || c.low_has(&["asynchttp", "ahc", "client"]))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.asynchttpclient-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // Jetty HttpClient `httpClient.newRequest(uri)` / `GET(uri)` / `POST(uri)` / `FORM(uri, f)`
    if (c.recv_has("HttpClient") || c.low.contains("httpclient") || c.low.contains("jetty"))
        && c.m_in(&["newRequest", "GET", "POST", "FORM"])
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.jetty-httpclient-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // LINE Armeria `WebClient.of(url)` / `WebClient.builder(url)`
    if is_exact_class_receiver(c.obj, "WebClient")
        && c.m_in(&["of", "builder"])
        && !c.args.is_empty()
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.armeria-webclient-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // gRPC-Java `ManagedChannelBuilder.forTarget(target)` / `forAddress(host, port)`
    if (is_exact_class_receiver(c.obj, "ManagedChannelBuilder")
        && c.m_in(&["forTarget", "forAddress"]))
        || (is_exact_class_receiver(c.obj, "Grpc")
            && c.m_in(&["newChannelBuilder", "newChannelBuilderForAddress"]))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.grpc-channel-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // Apache Dubbo `referenceConfig.setUrl(url)`
    if c.m == "setUrl"
        && (c.recv_is(&["ReferenceConfig", "ReferenceConfigBase"])
            || c.low_has(&["referenceconfig", "dubbo"]))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.dubbo-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    None
}

/// Minimum argument count at which a Camel template call's argument 0 is the endpoint URI
/// (shorter overloads send the body to the default endpoint).
fn camel_endpoint_min_args(m: &str) -> Option<usize> {
    match m {
        "to" | "receive" | "receiveBody" | "receiveBodyNoWait" => Some(1),
        "sendBody" | "requestBody" | "asyncSendBody" | "asyncRequestBody" | "send" | "request" => {
            Some(2)
        }
        "sendBodyAndHeaders" | "requestBodyAndHeaders" => Some(3),
        "sendBodyAndHeader" | "requestBodyAndHeader" => Some(4),
        _ => None,
    }
}

/// Apache Camel, Apache CXF, Thymeleaf, Ktor, Helidon and Ratpack sinks.
fn match_integration_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    let camel_template = c.recv_is(&[
        "ProducerTemplate",
        "FluentProducerTemplate",
        "ConsumerTemplate",
    ]) || c.low_has(&["producertemplate", "consumertemplate"]);
    if camel_template && camel_endpoint_min_args(c.m).is_some_and(|n| c.args.len() >= n) {
        return hit(
            "CWE-918",
            "otto.verifier.java.camel-endpoint-injection",
            "Tainted endpoint URI reaches a Camel producer/consumer template.",
            Index(0),
        );
    }
    if (c.obj.ends_with("SimpleBuilder") && c.m_in(&["simple", "simpleExpression"]))
        || (c.m_in(&["createExpression", "createPredicate"]) && c.low.contains("language"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.camel-expression",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m_in(&["process", "processThrottled"])
        && (c.recv_is(&[
            "TemplateEngine",
            "SpringTemplateEngine",
            "SpringWebFluxTemplateEngine",
            "ITemplateEngine",
        ]) || c.low.contains("templateengine"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.thymeleaf-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    if (c.obj.ends_with("JAXRSClientFactory") && c.m == "create")
        || (c.m == "setAddress" && (c.recv_has("FactoryBean") || c.low.contains("factory")))
    {
        return hit(
            "CWE-918",
            "otto.verifier.java.cxf-client-ssrf",
            SSRF_MSG,
            Index(0),
        );
    }
    // Ktor / Helidon typed HTTP clients `client.get(url)` (receiver type required: `get` is
    // far too common to match by name)
    if c.recv_is(&["HttpClient", "WebClient", "Http1Client", "Http2Client"])
        && c.m_in(&[
            "get",
            "post",
            "put",
            "delete",
            "patch",
            "head",
            "options",
            "request",
            "prepareGet",
            "preparePost",
        ])
    {
        return hit("CWE-918", "otto.verifier.java.ssrf", SSRF_MSG, Index(0));
    }
    if c.m == "respondRedirect" {
        return hit(
            "CWE-601",
            "otto.verifier.java.ktor-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    // Ratpack `response.send("text/html", body)` / `contentType("text/html").send(body)`
    if c.m == "send" && c.low.contains("response") {
        let html_ct =
            matches!(c.args.first(), Some(AbstractValue::ConstStr(ct)) if ct.contains("html"));
        if html_ct && c.args.len() >= 2 {
            return hit(
                "CWE-79",
                "otto.verifier.java.ratpack-xss",
                XSS_MSG,
                Index(1),
            );
        }
        if c.low.contains("contenttype(\"text/html") {
            return hit(
                "CWE-79",
                "otto.verifier.java.ratpack-xss",
                XSS_MSG,
                Index(0),
            );
        }
    }
    None
}

fn match_redirect_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{Index, Last};
    if c.m == "sendRedirect" {
        return hit(
            "CWE-601",
            "otto.verifier.java.servlet-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    // LINE Armeria `HttpResponse.ofRedirect(status, location)` / `ofRedirect(location)`
    if c.m == "ofRedirect" && (c.obj.ends_with("HttpResponse") || c.recv_is(&["HttpResponse"])) {
        return hit(
            "CWE-601",
            "otto.verifier.java.armeria-redirect",
            REDIRECT_MSG,
            Last,
        );
    }
    // JAX-RS `Response.seeOther(uri)`, Micronaut `HttpResponse.redirect(uri)` (static refs)
    if c.obj.ends_with("Response")
        && c.m_in(&[
            "seeOther",
            "temporaryRedirect",
            "permanentRedirect",
            "redirect",
        ])
    {
        return hit(
            "CWE-601",
            "otto.verifier.java.rest-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    // Javalin `ctx.redirect`, Vert.x `RoutingContext.redirect`, Spark/Blade `res.redirect`,
    // Play/Ninja `Results.redirect`/`redirectTemporary`, JSF `ExternalContext.redirect`,
    // Pippo `RouteContext.redirect`
    if c.m_in(&["redirect", "redirectTemporary"])
        && (c.recv_is(&[
            "Context",
            "RoutingContext",
            "Response",
            "ExternalContext",
            "RouteContext",
        ]) || c.obj.ends_with("getExternalContext()")
            || matches!(
                c.obj,
                "" | "this"
                    | "ctx"
                    | "context"
                    | "rc"
                    | "routingContext"
                    | "routeContext"
                    | "res"
                    | "resp"
                    | "response"
                    | "Results"
                    | "Controller"
            )
            || c.obj.ends_with(".Results"))
    {
        return hit(
            "CWE-601",
            "otto.verifier.java.web-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    // Spring `ResponseEntity.status(FOUND).location(uri)`, JAX-RS `Response.ok().location(uri)`
    if c.m == "location"
        && (contains_any(c.obj, &["ResponseEntity", "Response.", "HttpResponse"])
            || c.recv_is(&["ResponseBuilder", "BodyBuilder", "HeadersBuilder"]))
    {
        return hit(
            "CWE-601",
            "otto.verifier.java.rest-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    // Spring `HttpHeaders.setLocation(uri)` & Vaadin `UI.getCurrent().getPage().setLocation(url)`
    if c.m == "setLocation"
        && (c.recv_is(&["HttpHeaders", "Page"])
            || c.obj.contains("getPage()")
            || c.low_has(&["headers", "page"]))
    {
        return hit(
            "CWE-601",
            "otto.verifier.java.spring-redirect",
            REDIRECT_MSG,
            Index(0),
        );
    }
    None
}

fn match_xss_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index, Unconditional};
    // Servlet / JSP writers (a plain file `PrintWriter` is deliberately not matched)
    if c.m_in(&["print", "println", "write", "format", "printf", "append"])
        && (c.obj.contains("getWriter()")
            || c.obj.contains("getOutputStream()")
            || c.recv_is(&["JspWriter", "ServletOutputStream"]))
    {
        return hit("CWE-79", "otto.verifier.java.servlet-xss", XSS_MSG, All);
    }
    // Javalin `ctx.html(...)` and Blade `response.html(...)`
    if c.m == "html"
        && c.obj != "Response"
        && (c.recv_is(&["Context", "Response"])
            || matches!(c.obj, "ctx" | "context" | "res" | "resp" | "response"))
    {
        return hit(
            "CWE-79",
            "otto.verifier.java.javalin-xss",
            XSS_MSG,
            Index(0),
        );
    }
    // Vert.x `ctx.response().end(...)` / `RoutingContext.end(...)`
    if (c.m_in(&["end", "write"])
        && (c.recv_is(&["HttpServerResponse"]) || c.obj.ends_with("response()")))
        || (c.m == "end" && c.recv_is(&["RoutingContext"]))
    {
        return hit("CWE-79", "otto.verifier.java.vertx-xss", XSS_MSG, Index(0));
    }
    // SparkJava `res.body(html)` (default content type is text/html)
    if c.m == "body"
        && c.obj != "Response"
        && (c.recv_is(&["Response"]) || matches!(c.obj, "res" | "response"))
    {
        return hit("CWE-79", "otto.verifier.java.spark-xss", XSS_MSG, Index(0));
    }
    // Undertow `exchange.getResponseSender().send(...)`
    if c.m == "send" && c.obj.contains("getResponseSender()") {
        return hit(
            "CWE-79",
            "otto.verifier.java.undertow-xss",
            XSS_MSG,
            Index(0),
        );
    }
    // Vaadin `page.executeJs(...)`, `element.setProperty("innerHTML", ...)`
    if c.m == "executeJs"
        && (c.recv_is(&["Page", "Element"])
            || c.obj.contains("getPage()")
            || c.obj.contains("getElement()"))
    {
        return hit("CWE-79", "otto.verifier.java.vaadin-xss", XSS_MSG, Index(0));
    }
    if c.m == "setProperty"
        && (c.recv_is(&["Element"]) || c.obj.contains("getElement()"))
        && matches!(
            c.args.first(),
            Some(AbstractValue::ConstStr(p)) if p == "innerHTML" || p == "outerHTML"
        )
    {
        return hit("CWE-79", "otto.verifier.java.vaadin-xss", XSS_MSG, Index(1));
    }
    // Apache Wicket `label.setEscapeModelStrings(false)` disables auto-escaping
    if c.m == "setEscapeModelStrings"
        && matches!(c.args.first(), Some(AbstractValue::ConstBool(false)))
    {
        return hit(
            "CWE-79",
            "otto.verifier.java.wicket-unescaped-model",
            "Apache Wicket setEscapeModelStrings(false) disables HTML escaping.",
            Unconditional,
        );
    }
    // Pippo `routeContext.html().send(raw)`
    if c.m == "send" && c.obj.ends_with(".html()") {
        return hit("CWE-79", "otto.verifier.java.pippo-xss", XSS_MSG, Index(0));
    }
    // Ninja Framework `Results.html().renderRaw(raw)`
    if c.m == "renderRaw" && (c.obj.contains("Results") || c.recv_is(&["Result"])) {
        return hit("CWE-79", "otto.verifier.java.ninja-xss", XSS_MSG, Index(0));
    }
    None
}

fn match_header_session_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::FirstN;
    let servlet_response = c.recv_is(&[
        "HttpServletResponse",
        "ServletResponse",
        "HttpServletResponseWrapper",
    ]) || c.low.contains("response")
        || matches!(c.low.as_str(), "resp" | "res");
    if c.m_in(&["addHeader", "setHeader"]) && servlet_response {
        return hit(
            "CWE-113",
            "otto.verifier.java.servlet-header-injection",
            "Tainted data reaches an HTTP response header (CRLF injection).",
            FirstN(2),
        );
    }
    // Jooby `ctx.setResponseHeader(name, value)`
    if c.m == "setResponseHeader" && (c.recv_is(&["Context"]) || matches!(c.obj, "ctx" | "context"))
    {
        return hit(
            "CWE-113",
            "otto.verifier.java.jooby-header-injection",
            "Tainted data reaches a Jooby response header (CRLF injection).",
            FirstN(2),
        );
    }
    if c.m_in(&["setAttribute", "putValue"])
        && (c.recv_is(&["HttpSession"])
            || c.obj.contains("getSession(")
            || c.low.contains("session"))
    {
        return hit(
            "CWE-501",
            "otto.verifier.java.servlet-trust-boundary",
            "Tainted data is stored in the HTTP session (trust boundary violation).",
            FirstN(2),
        );
    }
    None
}

const VERTX_FS_ONE_PATH: &[&str] = &[
    "readFile",
    "readFileBlocking",
    "open",
    "openBlocking",
    "writeFile",
    "writeFileBlocking",
    "delete",
    "deleteBlocking",
    "deleteRecursive",
    "deleteRecursiveBlocking",
    "readDir",
    "readDirBlocking",
    "mkdir",
    "mkdirBlocking",
    "mkdirs",
    "mkdirsBlocking",
    "createFile",
    "createFileBlocking",
    "truncate",
    "truncateBlocking",
];

const VERTX_FS_TWO_PATHS: &[&str] = &[
    "copy",
    "copyBlocking",
    "copyRecursive",
    "copyRecursiveBlocking",
    "move",
    "moveBlocking",
];

fn match_path_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{FirstN, Index};
    if c.m == "getRequestDispatcher" {
        return hit(
            "CWE-22",
            "otto.verifier.java.servlet-dispatcher-path",
            PATH_MSG,
            Index(0),
        );
    }
    if c.m_in(&["forward", "include"]) && (c.recv_is(&["PageContext"]) || c.low == "pagecontext") {
        return hit(
            "CWE-22",
            "otto.verifier.java.jsp-include-path",
            PATH_MSG,
            Index(0),
        );
    }
    if c.m_in(&[
        "getResourceAsStream",
        "getResource",
        "getRealPath",
        "getResourcePaths",
    ]) && (c.recv_is(&["ServletContext"]) || c.obj.contains("ServletContext"))
    {
        return hit(
            "CWE-22",
            "otto.verifier.java.servlet-context-path",
            PATH_MSG,
            Index(0),
        );
    }
    if c.m == "getResource"
        && (c.recv_is(&[
            "ResourceLoader",
            "DefaultResourceLoader",
            "ResourcePatternResolver",
            "ApplicationContext",
            "WebApplicationContext",
        ]) || c.low_has(&["resourceloader", "applicationcontext"]))
    {
        return hit(
            "CWE-22",
            "otto.verifier.java.spring-resource-path",
            PATH_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("ResourceUtils") && c.m_in(&["getFile", "getURL"]) {
        return hit(
            "CWE-22",
            "otto.verifier.java.spring-resource-path",
            PATH_MSG,
            Index(0),
        );
    }
    let vertx_fs = c.recv_is(&["FileSystem"])
        || c.obj.ends_with("fileSystem()")
        || c.low.contains("filesystem")
        || c.low == "fs";
    if vertx_fs && c.m_in(VERTX_FS_ONE_PATH) {
        return hit(
            "CWE-22",
            "otto.verifier.java.vertx-fs-path",
            PATH_MSG,
            Index(0),
        );
    }
    if vertx_fs && c.m_in(VERTX_FS_TWO_PATHS) {
        return hit(
            "CWE-22",
            "otto.verifier.java.vertx-fs-path",
            PATH_MSG,
            FirstN(2),
        );
    }
    if c.m == "sendFile" && (c.recv_is(&["HttpServerResponse"]) || c.obj.ends_with("response()")) {
        return hit(
            "CWE-22",
            "otto.verifier.java.vertx-fs-path",
            PATH_MSG,
            Index(0),
        );
    }
    // JTE (`gg.jte.TemplateEngine`): auto-escapes template model params (arg 1+), so a
    // constant template name with tainted model data is safe; only a tainted template path
    // at arg 0 is a path-traversal sink.
    if c.m == "render" && (c.recv_is(&["JteTemplateEngine"]) || c.low.contains("jte")) {
        return hit(
            "CWE-22",
            "otto.verifier.java.jte-template-path",
            PATH_MSG,
            Index(0),
        );
    }
    None
}
