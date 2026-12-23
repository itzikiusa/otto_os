//! Sinks matched by the receiver's declared class: directory lookups, HTTP request factories, JDBC
//! URLs, LDAP and XPath libraries, XML loaders and file helpers.

use super::{CODE_MSG, DESER_MSG, PATH_MSG, SSRF_MSG, XPATH_MSG, XSS_MSG, XXE_MSG};
use crate::verifier::eval::{cwe_to_mask, AbstractValue};
use crate::verifier::frameworks::{FrameworkSinkHit, SinkArgScope};
use SinkArgScope::{All, Index, Receiver};

const JNDI_MSG: &str = "Untrusted name reaches a JNDI lookup, which can load remote objects.";
pub(crate) const XSLT_MSG: &str =
    "Untrusted text is compiled as an XSLT stylesheet, which can run code and read files.";
const JDBC_URL_MSG: &str =
    "Untrusted JDBC URL opens a database connection (SSRF, or code execution in some drivers).";
const LDAP_MSG: &str = "Untrusted data reaches an LDAP search base or filter.";

const REFLECTION_MSG: &str = "Untrusted text chooses the class that is loaded.";

struct TypedSink {
    /// Text the file must contain when the class names are too common, such as an import.
    needs: &'static str,
    classes: &'static [&'static str],
    methods: &'static [&'static str],
    scope: SinkArgScope,
    cwe: &'static str,
    rule_id: &'static str,
    message: &'static str,
}

const fn sink(
    needs: &'static str,
    classes: &'static [&'static str],
    methods: &'static [&'static str],
    scope: SinkArgScope,
    kind: (&'static str, &'static str, &'static str),
) -> TypedSink {
    TypedSink {
        needs,
        classes,
        methods,
        scope,
        cwe: kind.0,
        rule_id: kind.1,
        message: kind.2,
    }
}

type Kind = (&'static str, &'static str, &'static str);
const JNDI: Kind = ("CWE-74", "otto.verifier.java.jndi-injection", JNDI_MSG);
const XSLT: Kind = ("CWE-74", "otto.verifier.java.xslt-injection", XSLT_MSG);
const HTTP: Kind = ("CWE-918", "otto.verifier.java.http-request-ssrf", SSRF_MSG);
const JDBC_URL: Kind = ("CWE-918", "otto.verifier.java.jdbc-url-ssrf", JDBC_URL_MSG);
const LOADER: Kind = ("CWE-918", "otto.verifier.java.remote-loader-ssrf", SSRF_MSG);
const LDAP: Kind = (
    "CWE-90",
    "otto.verifier.java.ldap-search-injection",
    LDAP_MSG,
);
const XPATH: Kind = ("CWE-643", "otto.verifier.java.xpath-library", XPATH_MSG);
const XML: Kind = ("CWE-611", "otto.verifier.java.xml-loader-xxe", XXE_MSG);
const DESER: Kind = (
    "CWE-502",
    "otto.verifier.java.object-reader-deser",
    DESER_MSG,
);
const PATH: Kind = ("CWE-22", "otto.verifier.java.file-helper-path", PATH_MSG);
const CODE: Kind = ("CWE-94", "otto.verifier.java.script-library", CODE_MSG);
const REFLECTION: Kind = (
    "CWE-470",
    "otto.verifier.java.unsafe-reflection",
    REFLECTION_MSG,
);
const XSS: Kind = ("CWE-79", "otto.verifier.java.faces-xss", XSS_MSG);

const VERBS: &[&str] = &[
    "get", "post", "put", "delete", "head", "patch", "options", "trace",
];
const LDAP_CLIENTS: &[&str] = &[
    "LDAPConnection",
    "LDAPInterface",
    "FullLDAPInterface",
    "LDAPConnectionPool",
    "LdapConnection",
    "LdapNetworkConnection",
];
const DATA_SOURCES: &[&str] = &[
    "DriverManagerDataSource",
    "SingleConnectionDataSource",
    "SimpleDriverDataSource",
    "BasicDataSource",
    "DruidDataSource",
    "MysqlDataSource",
    "PGSimpleDataSource",
    "ComboPooledDataSource",
    "HikariConfig",
    "HikariDataSource",
];

const METHOD_SINKS: &[TypedSink] = &[
    sink(
        ".naming",
        &["Context", "DirContext", "LdapContext"],
        &["lookup", "lookupLink", "rename", "list", "listBindings"],
        Index(0),
        JNDI,
    ),
    sink(
        "",
        &[
            "InitialContext",
            "InitialDirContext",
            "InitialLdapContext",
            "JndiTemplate",
        ],
        &[
            "lookup",
            "lookupLink",
            "doLookup",
            "rename",
            "list",
            "listBindings",
        ],
        Index(0),
        JNDI,
    ),
    sink(
        "",
        &["LdapTemplate", "LdapOperations"],
        &[
            "lookup",
            "lookupContext",
            "findByDn",
            "rename",
            "list",
            "listBindings",
        ],
        Index(0),
        JNDI,
    ),
    sink(
        "",
        &["JMXConnectorFactory"],
        &["connect", "newJMXConnector"],
        Index(0),
        JNDI,
    ),
    // Apache HttpClient 4 and 5.
    sink(
        "",
        &[
            "BasicHttpRequests",
            "SimpleHttpRequests",
            "ClassicHttpRequests",
        ],
        VERBS,
        Index(0),
        HTTP,
    ),
    sink(
        "",
        &[
            "BasicHttpRequests",
            "SimpleHttpRequests",
            "ClassicHttpRequests",
            "SimpleHttpRequest",
        ],
        &["create"],
        Index(1),
        HTTP,
    ),
    sink("org.apache.h", &["Request"], &["create"], Index(1), HTTP),
    sink(
        "",
        &[
            "HttpRequestFactory",
            "DefaultHttpRequestFactory",
            "DefaultClassicHttpRequestFactory",
        ],
        &["newHttpRequest"],
        Index(1),
        HTTP,
    ),
    sink("", &["HttpAsyncRequester"], &["connect"], Index(0), HTTP),
    sink(
        "play.libs.ws",
        &["WSClient", "StandaloneWSClient"],
        &["url"],
        Index(0),
        HTTP,
    ),
    // JDBC URLs.
    sink(
        "",
        &["DriverManager"],
        &["getConnection"],
        Index(0),
        JDBC_URL,
    ),
    sink("java.sql", &["Driver"], &["connect"], Index(0), JDBC_URL),
    sink("", &["DataSourceBuilder"], &["url"], Index(0), JDBC_URL),
    sink(
        "",
        DATA_SOURCES,
        &["setUrl", "setURL", "setJdbcUrl"],
        Index(0),
        JDBC_URL,
    ),
    sink("", &["Jdbi"], &["create", "open"], Index(0), JDBC_URL),
    // Sockets and code loaded over the network.
    sink("", &["URLClassLoader"], &["newInstance"], Index(0), LOADER),
    sink(
        "",
        &["Socket", "DatagramSocket"],
        &["connect"],
        Index(0),
        LOADER,
    ),
    sink(
        "",
        LDAP_CLIENTS,
        &["search", "searchForEntry", "asyncSearch"],
        All,
        LDAP,
    ),
    sink(
        "org.dom4j",
        &["Document", "Element", "Node", "Branch"],
        &[
            "selectObject",
            "selectNodes",
            "selectSingleNode",
            "valueOf",
            "numberValueOf",
            "matches",
            "createXPath",
        ],
        All,
        XPATH,
    ),
    sink(
        "org.dom4j",
        &["DocumentFactory", "DocumentHelper", "ProxyDocumentFactory"],
        &["createPattern", "createXPath", "createXPathFilter"],
        Index(0),
        XPATH,
    ),
    sink(
        "org.dom4j",
        &["DocumentHelper"],
        &["selectNodes", "sort"],
        Index(0),
        XPATH,
    ),
    // XML loaders that resolve external entities.
    sink(
        "simpleframework",
        &["Persister"],
        &["validate", "read"],
        Index(1),
        XML,
    ),
    sink("", &["CDAUtil"], &["load", "loadAs"], All, XML),
    // Readers that build any class named in the input.
    sink(
        "ho.yaml",
        &["Yaml", "YamlConfig"],
        &["load", "loadStream", "loadStreamOfType", "loadType"],
        Index(0),
        DESER,
    ),
    sink(
        "cedarsoftware",
        &["JsonReader"],
        &["jsonToJava"],
        Index(0),
        DESER,
    ),
    sink(
        "cedarsoftware",
        &["JsonReader"],
        &["readObject"],
        Receiver,
        DESER,
    ),
    sink(
        "esotericsoftware",
        &["YamlReader"],
        &["read"],
        Receiver,
        DESER,
    ),
    sink("castor", &["Unmarshaller"], &["unmarshal"], Index(0), DESER),
    // Fastjson 1 builds the class named in the text unless the caller names one.
    sink(
        "com.alibaba.fastjson.",
        &["JSON", "JSONObject"],
        &["parse", "parseObject"],
        Index(0),
        DESER,
    ),
    // Files.
    sink("lucene", &["FSDirectory"], &["open"], Index(0), PATH),
    sink(
        "",
        &["Class", "ClassLoader", "Module"],
        &[
            "getResourceAsStream",
            "getResource",
            "getSystemResourceAsStream",
        ],
        Index(0),
        PATH,
    ),
    sink("", &["File"], &["renameTo"], Index(0), PATH),
    sink("", &["File"], &["createTempFile"], Index(2), PATH),
    sink(
        "org.apache.commons.io",
        &["FileUtils"],
        &[
            "openInputStream",
            "openOutputStream",
            "readFileToString",
            "readFileToByteArray",
            "readLines",
            "writeStringToFile",
            "writeByteArrayToFile",
            "write",
            "deleteDirectory",
            "deleteQuietly",
            "forceDelete",
        ],
        Index(0),
        PATH,
    ),
    sink("", &["Part"], &["write"], Index(0), PATH),
    sink("", &["Jsoup"], &["connect"], Index(0), HTTP),
    sink("", &["Class"], &["forName"], Index(0), REFLECTION),
    sink("", &["ClassLoader"], &["loadClass"], Index(0), REFLECTION),
    // Script and expression libraries.
    sink(
        "mvel",
        &["TemplateCompiler"],
        &["compileTemplate"],
        Index(0),
        CODE,
    ),
    sink(
        "mvel",
        &["MvelScriptEngine"],
        &["compile", "compiledScript"],
        Index(0),
        CODE,
    ),
    // A stylesheet can call Java methods.
    sink(
        "saxon",
        &["XsltCompiler"],
        &[
            "compile",
            "compilePackage",
            "loadExecutablePackage",
            "loadLibraryPackage",
        ],
        Index(0),
        XSLT,
    ),
    sink(
        "codehaus.groovy",
        &["CompilationUnit"],
        &["compile"],
        Receiver,
        CODE,
    ),
    sink("faces", &["ResponseWriter"], &["write"], Index(0), XSS),
];

/// Constructors that open the resource, with the index of the untrusted argument.
const CTOR_SINKS: &[TypedSink] = &[
    sink(
        "",
        &[
            "BasicHttpRequest",
            "BasicClassicHttpRequest",
            "HttpUriRequestBase",
            "ConfigurableHttpRequest",
            "SimpleHttpRequest",
            "BasicHttpEntityEnclosingRequest",
            "BasicRequestLine",
        ],
        &[],
        Index(1),
        HTTP,
    ),
    sink("", &["Socket"], &[], Index(0), LOADER),
    sink("", &["URLClassLoader"], &[], All, LOADER),
    sink(
        "",
        &[
            "HikariConfig",
            "DriverManagerDataSource",
            "SingleConnectionDataSource",
        ],
        &[],
        Index(0),
        JDBC_URL,
    ),
    sink(
        "lucene",
        &["MMapDirectory", "NIOFSDirectory", "SimpleFSDirectory"],
        &[],
        Index(0),
        PATH,
    ),
    sink(
        "",
        &["RandomAccessFile", "StreamResult"],
        &[],
        Index(0),
        PATH,
    ),
    sink(
        "mvel",
        &[
            "ExpressionCompiler",
            "TemplateCompiler",
            "CompiledAccExpression",
        ],
        &[],
        Index(0),
        CODE,
    ),
    sink(
        "",
        &["DefaultXPath", "XPathPattern", "Dom4jXPath", "DOMXPath"],
        &[],
        Index(0),
        XPATH,
    ),
];

const FILE_ACTIONS: &[&str] = &[
    "canExecute",
    "canRead",
    "canWrite",
    "createNewFile",
    "delete",
    "deleteOnExit",
    "exists",
    "isDirectory",
    "isFile",
    "isHidden",
    "list",
    "listFiles",
    "mkdir",
    "mkdirs",
    "renameTo",
    "setExecutable",
    "setLastModified",
    "setReadOnly",
    "setReadable",
    "setWritable",
];

/// Objects that carry what their setters were given to a later call.
pub(crate) const HOLDER_CLASSES: &[&str] =
    &["SearchRequest", "SearchRequestImpl", "CompilationUnit"];

fn hit(sink: &TypedSink, scope: SinkArgScope) -> FrameworkSinkHit {
    FrameworkSinkHit {
        cwe: sink.cwe,
        mask: cwe_to_mask(sink.cwe),
        rule_id: sink.rule_id,
        message: sink.message,
        scope,
    }
}

pub(crate) fn match_typed_sink(
    source: &str,
    class: &str,
    method: &str,
    object: &str,
    arg_texts: &[&str],
) -> Option<FrameworkSinkHit> {
    // `((File) value).delete()`: a file that no constructor in this method was checked for.
    if class == "File" && object.starts_with('(') && FILE_ACTIONS.contains(&method) {
        return Some(FrameworkSinkHit {
            cwe: PATH.0,
            mask: cwe_to_mask(PATH.0),
            rule_id: PATH.1,
            message: PATH.2,
            scope: Receiver,
        });
    }
    // Safe when the class to build is named, or when json-io is told to build plain maps.
    let second = arg_texts.get(1).copied();
    let builds_one_class = match class {
        "JSON" | "JSONObject" => second.is_some_and(|t| t.ends_with(".class")),
        "JsonReader" => method == "jsonToJava" && second.is_some_and(|t| t != "null"),
        _ => false,
    };
    if builds_one_class {
        return None;
    }
    // An AttributesMapper reads plain attributes and never builds the stored object.
    if class.starts_with("Ldap") && arg_texts.iter().any(|a| a.contains("AttributesMapper")) {
        return None;
    }
    METHOD_SINKS
        .iter()
        .find(|s| {
            s.classes.contains(&class) && s.methods.contains(&method) && source.contains(s.needs)
        })
        .map(|s| hit(s, s.scope))
}

pub(crate) fn match_typed_constructor(
    source: &str,
    class: &str,
    args: &[AbstractValue],
) -> Option<FrameworkSinkHit> {
    // `new RequestEntity(body, headers, method, url, type)`: everything after the body.
    if class == "RequestEntity" {
        let at = (1..args.len()).find(|&i| args[i].is_any_tainted())?;
        return Some(FrameworkSinkHit {
            cwe: HTTP.0,
            mask: 0,
            rule_id: HTTP.1,
            message: HTTP.2,
            scope: Index(at),
        });
    }
    CTOR_SINKS
        .iter()
        .find(|s| s.classes.contains(&class) && source.contains(s.needs))
        .map(|s| hit(s, s.scope))
}
