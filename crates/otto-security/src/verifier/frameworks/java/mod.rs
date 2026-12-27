//! Java framework knowledge catalog for the Stage-2 Java abstract interpreter (`eval.rs`).
//!
//! Organised into modular submodules:
//! - [`sources`] — annotated handler parameters, request object types, accessors, JDK pure eval
//! - [`sanitizers`] — CWE-typed library sanitizers, safe builders (Spring LDAP, Commons Validator)
//! - [`sinks_data`] — SQL, ORMs, BigData SQL engines, NoSQL, search, graph, GraphQL sinks
//! - [`sinks_web`] — SSRF / HTTP / RPC clients, integration, redirects, XSS, headers, paths
//! - [`sinks_extra`] — deserialization (with safe JSON exemptions), EL, scripts, templates,
//!   XML/XXE/XPath, LDAP, OS command / SSH execution, and weak cryptography
//!
//! Contract with the interpreter:
//! - Every matcher is pure string matching over the call shape the interpreter already has
//!   (`obj_txt`, resolved receiver class, method name, evaluated arguments). No regex, no I/O.
//! - Unknown APIs return `None` / `false`, so the interpreter keeps its conservative default.
//! - SQL sinks check ONLY the SQL text argument; bound parameters never make a call tainted.
//!   MyBatis `SqlSession.selectList("mapper.id", param)` is deliberately not a sink: argument 0
//!   names a mapped statement and the parameter is bound by the mapper.
//! - Generic `.execute(...)` is a SQL sink only on a JDBC / JDBI receiver, never on an HTTP
//!   client or executor (`httpClient.execute(get)`, `executor.execute(task)`).
//! - Sanitizer masks are CWE-typed: an HTML escaper never sanitizes SQL, command, or path data.
//!   ESAPI `encodeForSQL(codec, input)` style APIs take their input at a non-zero index, reported
//!   by [`framework_sanitizer_input_index`].
//! - CWE-918 (SSRF), CWE-943 (NoSQL injection), and CWE-327/328 (weak crypto) have no dedicated
//!   `CWE_MASK_*` bit, so their hits carry mask `0`; `is_tainted_for(0)` treats any tainted or
//!   partially sanitized value as tainted, which keeps those sinks conservative.

mod sanitizers;
mod sinks_data;
mod sinks_extra;
mod sinks_typed;
mod sinks_web;
mod sources;
#[cfg(test)]
mod tests;

use crate::verifier::eval::{cwe_to_mask, AbstractValue};
use crate::verifier::frameworks::{contains_any, FrameworkSinkHit, SinkArgScope};

pub(crate) use sanitizers::{
    eval_jdk_pure_method, eval_safe_builder_call, eval_safe_builder_ctor, extract_type_package,
    framework_sanitizer_input_index, framework_sanitizer_mask, is_exact_class_receiver,
    is_fixed_host_url_prefix, is_nontrivial_const_path_dir, is_trusted_jvm_property,
    join_const_path_args,
};
pub(crate) use sinks_typed::{match_typed_constructor, match_typed_sink, HOLDER_CLASSES, XSLT_MSG};
pub(crate) use sources::{
    is_annotated_source_param, is_external_source_call, is_framework_request_type,
    is_framework_source_call,
};

/// Distinct, real-world JVM frameworks and libraries with active matcher logic (sources,
/// sinks, safe exemptions, or CWE-typed sanitizers) in this catalog.
#[allow(dead_code)]
pub(crate) const CATALOG_FRAMEWORKS: &[&str] = &[
    // Spring ecosystem
    "Spring Boot / MVC / WebFlux",
    "Spring JDBC / JdbcClient",
    "Spring Data JPA",
    "Spring Data LDAP",
    "Spring Expression Language (SpEL)",
    "Spring Data MongoDB",
    "Spring Data Redis",
    "Spring Data Cassandra",
    "Spring Data R2DBC",
    "Spring Data Elasticsearch",
    "Spring Kafka",
    "Spring AMQP / RabbitMQ",
    // Jakarta EE / Web / RPC / Messaging / Serverless
    "Jakarta / Javax Servlet & JSP",
    "Jakarta Faces / JSF",
    "Jakarta JMS",
    "Jakarta REST (JAX-RS / Jersey / RESTEasy)",
    "Quarkus REST / Qute",
    "Micronaut",
    "Eclipse Vert.x",
    "Apache Struts 2",
    "Play Framework",
    "Dropwizard / JDBI",
    "Netty",
    "Undertow",
    "Javalin",
    "SparkJava",
    "Helidon",
    "Ratpack",
    "Ktor (JVM)",
    "Vaadin",
    "Apache Wicket",
    "LINE Armeria",
    "Jooby",
    "Blade",
    "Pippo",
    "Ninja Framework",
    "GraphQL Java",
    "Netflix DGS",
    "gRPC-Java",
    "Apache Thrift",
    "Apache Dubbo",
    "AWS Lambda Java",
    "Azure Functions Java",
    "Apache CXF",
    "Apache Camel",
    // SQL / ORMs / Drivers / BigData
    "Hibernate / Jakarta Persistence (JPA)",
    "MyBatis",
    "MyBatis-Plus",
    "jOOQ",
    "QueryDSL",
    "EclipseLink",
    "Ebean",
    "Sql2o",
    "Apache Commons DbUtils",
    "JetBrains Exposed",
    "ActiveJDBC",
    "ORMLite",
    "Doma2",
    "Apache Torque",
    "Apache Ignite",
    "Hazelcast SQL",
    "Trino / Presto JDBC",
    "Apache Calcite",
    "Apache Hive JDBC",
    "Apache Spark SQL",
    "Apache Cassandra (DataStax Driver)",
    "ClickHouse Java Client",
    // NoSQL / Search / Cache / Graph
    "MongoDB Java Driver",
    "Neo4j Java Driver",
    "Elasticsearch Java Client",
    "OpenSearch Java Client",
    "Couchbase Java SDK",
    "ArangoDB Java Driver",
    "Amazon DynamoDB SDK",
    "Apache SolrJ",
    "Infinispan",
    "OrientDB / JanusGraph (Gremlin)",
    "Jedis",
    "Lettuce",
    "Redisson",
    // Template engines
    "Thymeleaf",
    "FreeMarker",
    "Apache Velocity",
    "Pebble Templates",
    "Jinjava",
    "Groovy / Groovy Templates",
    "Mustache.java / JMustache",
    "Handlebars.java",
    "Jade4J",
    "JTE",
    "JTwig",
    // Expression & script engines
    "Jakarta EL",
    "OGNL",
    "MVEL",
    "Apache Commons JEXL",
    "JSR-223 ScriptEngine",
    "Mozilla Rhino",
    "BeanShell (BSH)",
    "Janino",
    "GraalJS / GraalVM Polyglot",
    "Jython",
    // HTTP clients
    "OkHttp",
    "Apache HttpClient / HttpAsyncClient",
    "OpenFeign",
    "java.net.http / java.net.URL",
    "Unirest",
    "AsyncHttpClient",
    "Jetty HttpClient",
    // Deserialization & JSON (including safe exemptions)
    "Jackson",
    "Fastjson",
    "XStream",
    "SnakeYAML",
    "Kryo",
    "Hessian / Burlap",
    "Java Serialization (ObjectInputStream / XMLDecoder)",
    "Flexjson",
    "Genson",
    "Gson",
    "Moshi",
    // XML / XPath / XSLT
    "dom4j",
    "JDOM2",
    "XOM",
    "Saxon",
    // OS command / SSH execution & Crypto
    "Apache Commons Exec",
    "JSch",
    "SSHJ",
    "zt-exec",
    "NuProcess",
    "BouncyCastle",
    "Apache Shiro",
    // Sanitizers & Validators
    "OWASP Java Encoder",
    "OWASP ESAPI",
    "OWASP Java HTML Sanitizer",
    "OWASP AntiSamy",
    "Apache Commons Text / Lang",
    "Apache Commons Validator",
    "Google Guava",
    "Jsoup",
    "Unbescape",
];

// ---------------------------------------------------------------------------------------------
// Shared call shape and sink helpers
// ---------------------------------------------------------------------------------------------

pub(super) const SQL_MSG: &str =
    "Tainted SQL text reaches query execution (only the SQL argument is checked; bound parameters are safe).";
pub(super) const NOSQL_MSG: &str =
    "Tainted data reaches a raw NoSQL query, command document, or server-side script.";
pub(super) const CODE_MSG: &str =
    "Tainted data is evaluated as an expression, script, or template.";
pub(super) const DESER_MSG: &str = "Tainted data reaches an unsafe deserializer.";
pub(super) const SSRF_MSG: &str =
    "Tainted URL reaches an outbound HTTP request (server-side request forgery).";
pub(super) const REDIRECT_MSG: &str = "Tainted URL reaches an HTTP redirect (open redirect).";
pub(super) const XSS_MSG: &str = "Tainted data is written to an HTML response without encoding.";
pub(super) const PATH_MSG: &str = "Tainted path reaches a file or resource API (path traversal).";
pub(super) const XXE_MSG: &str =
    "Tainted XML reaches a parser without external entity restrictions (XXE).";
pub(super) const XPATH_MSG: &str = "Tainted data reaches an XPath expression (XPath injection).";
pub(super) const CMDI_MSG: &str = "Tainted command reaches OS or remote SSH command execution.";
pub(super) const CRYPTO_MSG: &str = "Weak or broken cryptographic algorithm is used.";

/// Call shape shared by all sink matchers.
pub(super) struct Call<'a> {
    pub(super) obj: &'a str,
    pub(super) low: std::borrow::Cow<'a, str>,
    pub(super) recv: Option<&'a str>,
    pub(super) m: &'a str,
    pub(super) args: &'a [AbstractValue],
}

impl Call<'_> {
    pub(super) fn recv_is(&self, classes: &[&str]) -> bool {
        self.recv.is_some_and(|c| classes.contains(&c))
    }

    pub(super) fn recv_has(&self, needle: &str) -> bool {
        self.recv.is_some_and(|c| c.contains(needle))
    }

    pub(super) fn low_has(&self, needles: &[&str]) -> bool {
        contains_any(&self.low, needles)
    }

    pub(super) fn m_in(&self, names: &[&str]) -> bool {
        names.contains(&self.m)
    }

    /// HTTP clients and executors: their `execute` / `query` are never SQL.
    pub(super) fn is_http_or_executor(&self) -> bool {
        self.low_has(&["http", "client", "executor", "resttemplate"])
            || self.recv_has("Http")
            || self.recv_has("Client")
            || self.recv_has("Executor")
    }
}

pub(super) fn hit(
    cwe: &'static str,
    rule_id: &'static str,
    message: &'static str,
    scope: SinkArgScope,
) -> Option<FrameworkSinkHit> {
    Some(FrameworkSinkHit {
        cwe,
        mask: cwe_to_mask(cwe),
        rule_id,
        message,
        scope,
    })
}

/// Zero-alloc call-level prefilter built once from [`SINK_TOKENS`] +
/// [`UNCONDITIONAL_TOKENS`] (leading `.` / trailing `(` stripped, case-insensitive).
fn java_call_ac() -> &'static aho_corasick::AhoCorasick {
    static AC: std::sync::OnceLock<aho_corasick::AhoCorasick> = std::sync::OnceLock::new();
    AC.get_or_init(|| {
        let mut pats: Vec<&str> = Vec::new();
        for &t in UNCONDITIONAL_TOKENS.iter().chain(SINK_TOKENS.iter()) {
            let trimmed = t.trim_matches(|c: char| matches!(c, '.' | '(' | ')'));
            if trimmed.is_empty() {
                continue;
            }
            for part in trimmed.split('.') {
                let p = part.trim_matches(|c: char| matches!(c, '(' | ')'));
                if !p.is_empty() {
                    pats.push(p);
                }
            }
        }
        aho_corasick::AhoCorasickBuilder::new()
            .ascii_case_insensitive(true)
            .build(pats)
            .expect("static Java call prefilter builds")
    })
}

/// Matches a method call against the Java framework sink catalog.
pub(crate) fn match_framework_sink(
    obj_txt: &str,
    recv_class: Option<&str>,
    mname: &str,
    args: &[AbstractValue],
) -> Option<FrameworkSinkHit> {
    let obj = obj_txt.trim();
    let ac = java_call_ac();
    if !ac.is_match(mname) && !ac.is_match(obj) && !recv_class.is_some_and(|r| ac.is_match(r)) {
        return None;
    }
    let low = if obj.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(obj.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(obj)
    };
    let call = Call {
        obj,
        low,
        recv: recv_class,
        m: mname,
        args,
    };
    sinks_extra::match_deser_code_xml_sink(&call)
        .or_else(|| sinks_web::match_ssrf_sink(&call))
        .or_else(|| sinks_data::match_data_sink(&call))
        .or_else(|| sinks_web::match_web_other_sink(&call))
        .or_else(|| sinks_extra::match_cmd_crypto_ldap_sink(&call))
}

/// Matches a constructor call (`new HttpGet(url)`, `new RedirectView(url)`,
/// `new BasicDBObject("$where", js)`, ...) by its type name (simple or qualified, generics
/// allowed) and, where the danger depends on a literal key, its evaluated arguments.
pub(crate) fn match_framework_constructor_sink(
    ctor_ty: &str,
    args: &[AbstractValue],
) -> Option<FrameworkSinkHit> {
    let base = ctor_ty.split('<').next().unwrap_or(ctor_ty).trim();
    let simple = base.rsplit('.').next().unwrap_or(base);
    sinks_data::match_datastore_constructor_sink(simple, args)
        .or_else(|| sinks_web::match_web_constructor_sink(simple, args))
        .or_else(|| sinks_extra::match_extra_constructor_sink(simple, args))
}

// ---------------------------------------------------------------------------------------------
// Prefilter
// ---------------------------------------------------------------------------------------------

/// Sinks that fire without any tainted argument (configuration / weak-algorithm sinks).
const UNCONDITIONAL_TOKENS: &[&str] = &[
    "getCanonicalPath",
    // Settings (eval/java_config.rs)
    "KeyPairGenerator",
    "KeyGenerator",
    "AlgorithmParameterGenerator",
    "GenParameterSpec",
    "Cipher.getInstance",
    "SecretKeySpec",
    "addCookie",
    ".csrf(",
    ".password(",
    "SecretKeyFactory",
    "Cipher.ENCRYPT_MODE",
    "SSLContext",
    "HostnameVerifier",
    "setSigningKey",
    "verifyWith",
    "Algorithm.none",
    "JWT.decode",
    "enableDefaultTyping",
    "activateDefaultTyping",
    "setAutoTypeSupport",
    "useClassMetadata",
    "setEscapeModelStrings",
    "setSSLOnConnect",
    "setStartTLS",
    "mail.smtp",
    "MD5Digest",
    "MD4Digest",
    "MD2Digest",
    "SHA1Digest",
    "DESEngine",
    "DESedeEngine",
    "RC4Engine",
    "RC2Engine",
    "BlowfishEngine",
    "createMD5",
    "createSHA1",
    "Md5Hash",
    "Sha1Hash",
];

const SINK_TOKENS: &[&str] = &[
    "printf",
    ".format(",
    // Helpers that open a URL or load a class
    "ImageIO",
    "IOUtils",
    "copyURLToFile",
    "readTree",
    "forName",
    "loadClass",
    // Regular expressions
    "Pattern.compile",
    "Pattern.matches",
    "RegExUtils",
    ".matches(",
    ".split(",
    ".replaceAll(",
    ".replaceFirst(",
    // Typed sinks (sinks_typed.rs) and view names
    "lookup",
    "listBindings",
    "findByDn",
    "PROVIDER_URL",
    "java.naming.provider.url",
    "JMXConnector",
    "HttpRequests",
    "RequestFactory",
    "Requester",
    "RequestEntity",
    "DriverManager",
    "DataSource",
    "Hikari",
    "Jdbi",
    ".connect(",
    "URLClassLoader",
    "Socket(",
    "LDAPConnection",
    "LdapConnection",
    "selectNodes",
    "selectSingleNode",
    "Persister",
    "CDAUtil",
    "YamlReader",
    "YamlConfig",
    "JsonReader",
    "Unmarshaller",
    "FSDirectory",
    "MMapDirectory",
    "RandomAccessFile",
    "renameTo",
    "createTempFile",
    "FileUtils",
    "CompilationUnit",
    "ResponseWriter",
    "TransformerFactory",
    "SchemaFactory",
    "XMLReader",
    "ModelAndView",
    "setViewName",
    "redirect:",
    "forward:",
    "ResponseEntity",
    ".entity(",
    "Response.ok",
    "@ResponseBody",
    "Mapping",
    "@GET",
    "@POST",
    "@PUT",
    "((File)",
    "JSON.parse",
    "JSONObject.parse",
    "WstxInputFactory",
    "Digester",
    "ExpressionCompiler",
    "TemplateCompiler",
    "MvelScriptEngine",
    "HttpHost",
    "StreamResult",
    "Validator",
    "WSClient",
    // SQL & BigData
    "jdbc",
    "Jdbc",
    "JDBC",
    "createQuery",
    "createNativeQuery",
    "createSQLQuery",
    "createSelectionQuery",
    "createMutationQuery",
    "sqlRestriction",
    "SqlRunner",
    "new SQL()",
    "Wrapper",
    "createUpdate",
    "preparedQuery",
    ".query(",
    ".execute(",
    ".select(",
    ".sql(",
    ".exec(",
    "DSL",
    "JpaSort",
    "executeCommand",
    "BasicQuery",
    "TransactionManager",
    "Base.",
    "queryRaw",
    "queryRawValue",
    "executeRaw",
    "executeRawNoArgs",
    "updateRaw",
    "SelectBuilder",
    "UpdateBuilder",
    "InsertBuilder",
    "DeleteBuilder",
    "BasePeer",
    "VerbatimSql",
    "SqlFieldsQuery",
    "SqlQuery",
    "IgniteSql",
    "getSql()",
    "SqlService",
    "SqlStatement",
    "TrinoStatement",
    "PrestoStatement",
    "StatementClientFactory",
    "SqlParser",
    "Planner",
    "HiveStatement",
    "SparkSession",
    "SQLContext",
    "spark.sql",
    // Code / template / deserialization / XML / XPath
    "parseExpression",
    "parseRaw",
    "ELProcessor",
    "createValueExpression",
    "createMethodExpression",
    "Ognl",
    "ValueStack",
    "TextParseUtil",
    "MVEL",
    "TemplateRuntime",
    "Jexl",
    "jexl",
    ".eval(",
    "GroovyShell",
    "parseClass",
    "Eval.",
    "evaluateString",
    "compileString",
    "Velocity",
    "velocity",
    "putTemplate",
    "getLiteralTemplate",
    "Jinjava",
    "createTemplate",
    "Template(",
    "Mustache",
    "mustache",
    "Handlebars",
    "handlebars",
    "compileInline",
    "Jade4J",
    "JadeConfiguration",
    "Qute",
    "qute",
    "JtwigTemplate",
    "inlineTemplate",
    "Interpreter",
    "ExpressionEvaluator",
    "ScriptEvaluator",
    "SimpleCompiler",
    ".cook(",
    "createFastEvaluator",
    "Polyglot",
    "polyglot",
    "Source.create",
    "PythonInterpreter",
    "execfile",
    "fromXML",
    "Yaml",
    "readObject",
    "readUnshared",
    "readClassAndObject",
    "BurlapInput",
    "Hessian2ObjectInput",
    "JavaObjectInput",
    "FastJsonObjectInput",
    "JSONDeserializer",
    "deserialize",
    "DefaultSerializer",
    "ObjectMessage",
    "getObject",
    "SAXReader",
    "saxReader",
    "DocumentHelper",
    "parseText",
    "SAXBuilder",
    "saxBuilder",
    "nu.xom",
    "XPathCompiler",
    "xpathCompiler",
    "xpath",
    "XPath",
    ".evaluate(",
    "XsltCompiler",
    "xsltCompiler",
    "session.run(",
    "tx.run(",
    // SSRF / HTTP / RPC
    "RestTemplate",
    "restTemplate",
    "WebClient",
    "webClient",
    "RestClient",
    "restClient",
    ".uri(",
    ".target(",
    "retrieve(",
    "exchange(",
    "baseUrl",
    "baseUri",
    "HttpRequest",
    ".url(",
    "HttpUrl",
    "HttpGet",
    "HttpPost",
    "HttpPut",
    "HttpDelete",
    "HttpPatch",
    "HttpHead",
    "RequestBuilder",
    "Request.",
    "setUri",
    "Abs(",
    "openConnection",
    "openStream",
    "UrlResource",
    "Unirest",
    "AsyncHttpClient",
    "prepareGet",
    "preparePost",
    "preparePut",
    "prepareDelete",
    "prepareRequest",
    "newRequest",
    "SimpleRequestBuilder",
    "SimpleHttpRequest",
    "forTarget",
    "forAddress",
    "newChannelBuilder",
    "THttpClient",
    "TSocket",
    "setUrl",
    // Web responses
    "sendRedirect",
    "redirect",
    "ofRedirect",
    "seeOther",
    "temporaryRedirect",
    "permanentRedirect",
    "RedirectToUrlException",
    ".location(",
    "setLocation",
    "RedirectView",
    "getWriter",
    "getOutputStream",
    "JspWriter",
    ".html(",
    "new Html(",
    "executeJs",
    "innerHTML",
    "outerHTML",
    "renderRaw",
    ".end(",
    ".write(",
    ".body(",
    "getResponseSender",
    "addHeader",
    "setHeader",
    "setResponseHeader",
    "setAttribute",
    "putValue",
    // Paths / LDAP / commands / SSH
    "getRequestDispatcher",
    "pageContext",
    "getResourceAsStream",
    "getResource",
    "getRealPath",
    "ResourceUtils",
    "FileSystemResource",
    "PathResource",
    "fileSystem",
    "FileSystem",
    "sendFile",
    "JteTemplateEngine",
    "jte",
    "LdapTemplate",
    "ldapTemplate",
    "CommandLine",
    "ChannelExec",
    "setCommand",
    "startSession()",
    "ProcessExecutor",
    "NuProcessBuilder",
    // Data stores & NoSQL & GraphQL
    "Cassandra",
    "cassandra",
    "CqlSession",
    "SimpleStatement",
    "raw(",
    "ClickHouse",
    "clickhouse",
    "Expressions.",
    "executeSQL",
    "executeNonSelectingSQL",
    "SQLCall",
    "DataReadQuery",
    "DataModifyQuery",
    "sqlQuery",
    "sqlUpdate",
    "SqlUpdate",
    "findNative",
    "QueryRunner",
    "createStatement",
    ".parse(",
    "Filters.where",
    "$where",
    "$function",
    "$accumulator",
    "BasicDBObject",
    "Jedis",
    "jedis",
    "Redis",
    "redis",
    "commands",
    "getScript()",
    "executableQuery",
    "Neo4j",
    "neo4j",
    "wrapperQuery",
    "StringQuery",
    "N1qlQuery",
    "analyticsQuery",
    "Arango",
    "arango",
    "ExecuteStatementRequest",
    "BatchStatementRequest",
    "withStatement",
    ".statement(",
    "SolrQuery",
    "setQuery",
    "addFilterQuery",
    "setFilterQueries",
    "OpenSearch",
    "openSearch",
    "withJson",
    "WrapperQuery",
    "QueryStringQuery",
    "QueryFactory",
    "infinispan",
    "Gremlin",
    "gremlin",
    "ODatabaseSession",
    "ODatabaseDocument",
    "GraphQL",
    "graphql",
    "ExecutionInput",
    // Integration frameworks (Camel, CXF, Thymeleaf, Ktor, Helidon, Ratpack)
    "ProducerTemplate",
    "producerTemplate",
    "ConsumerTemplate",
    "SimpleBuilder",
    "createExpression",
    "createPredicate",
    ".process(",
    "JAXRSClientFactory",
    "setAddress",
    "respondRedirect",
    ".send(",
    ".get(",
    ".post(",
];

const SOURCE_TOKENS: &[&str] = &[
    "ZipEntry",
    "JarEntry",
    "TarEntry",
    "ArchiveEntry",
    "@",
    "Request",
    "request",
    "req",
    "Context",
    "ctx",
    "Exchange",
    "exchange",
    "Cookie",
    "UriInfo",
    "Param",
    "getenv",
    "Reader",
    "Socket",
    "InputStream",
    "Scanner",
    "args",
    "Message",
    "Metadata",
    "ConsumerRecord",
    "Delivery",
    "Event",
    "event",
    "DataFetchingEnvironment",
];

/// Cheap textual prefilter: false only when the file cannot contain a framework sink reached
/// by an untrusted source (or an unconditional configuration sink).
pub(crate) fn might_contain_framework_sink(src: &str) -> bool {
    static UNCONDITIONAL_AC: std::sync::OnceLock<aho_corasick::AhoCorasick> =
        std::sync::OnceLock::new();
    static SINK_AC: std::sync::OnceLock<aho_corasick::AhoCorasick> = std::sync::OnceLock::new();
    static SOURCE_AC: std::sync::OnceLock<aho_corasick::AhoCorasick> = std::sync::OnceLock::new();
    if UNCONDITIONAL_AC
        .get_or_init(|| super::build_ac(UNCONDITIONAL_TOKENS))
        .is_match(src)
    {
        return true;
    }
    SINK_AC
        .get_or_init(|| super::build_ac(SINK_TOKENS))
        .is_match(src)
        && SOURCE_AC
            .get_or_init(|| super::build_ac(SOURCE_TOKENS))
            .is_match(src)
}
