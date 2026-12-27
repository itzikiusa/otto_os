//! Extra Java framework sinks: deserialization (with safe JSON exemptions), expression
//! languages, script engines, template engines, XML/XXE/XPath, LDAP, OS command execution
//! (SSH/process libraries), and weak cryptography.

use super::sanitizers::is_exact_class_receiver;
use super::{hit, Call, CMDI_MSG, CODE_MSG, CRYPTO_MSG, DESER_MSG, XPATH_MSG, XXE_MSG};
use crate::verifier::eval::AbstractValue;
use crate::verifier::frameworks::{contains_any, FrameworkSinkHit, SinkArgScope};

/// High-priority sinks checked before SSRF/SQL: deserialization, EL, scripts, templates, XML.
pub(super) fn match_deser_code_xml_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    match_deser_sink(c)
        .or_else(|| match_expression_language_sink(c))
        .or_else(|| match_script_engine_sink(c))
        .or_else(|| match_template_sink(c))
        .or_else(|| match_xml_xpath_sink(c))
}

/// Low-priority sinks checked after web/data sinks: LDAP, OS command, weak crypto.
pub(super) fn match_cmd_crypto_ldap_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, FirstN, Index, Unconditional};
    if (c.recv_is(&["LdapTemplate", "LdapOperations"]) || c.low.contains("ldaptemplate"))
        && c.m_in(&[
            "search",
            "searchForObject",
            "searchForContext",
            "authenticate",
            "find",
        ])
    {
        return hit(
            "CWE-90",
            "otto.verifier.java.spring-ldap-injection",
            "Tainted LDAP base or filter reaches Spring LdapTemplate.",
            FirstN(2),
        );
    }
    if c.obj.ends_with("CommandLine") && c.m == "parse" {
        return hit(
            "CWE-78",
            "otto.verifier.java.commons-exec-cmdi",
            "Tainted command line reaches Apache Commons Exec.",
            All,
        );
    }
    // JSch `ChannelExec.setCommand(cmd)`
    if c.m == "setCommand"
        && (c.recv_is(&["ChannelExec"])
            || c.low_has(&["channelexec", "jsch"])
            || (c.low.contains("channel") && c.low.contains("exec")))
    {
        return hit("CWE-78", "otto.verifier.java.jsch-cmdi", CMDI_MSG, Index(0));
    }
    // SSHJ `ssh.startSession().exec(cmd)` / `sshSession.exec(cmd)`
    if c.m == "exec"
        && (c.obj.contains("startSession()")
            || (c.recv_is(&["Session"]) && c.low.contains("ssh"))
            || c.low.contains("sshj"))
    {
        return hit("CWE-78", "otto.verifier.java.sshj-cmdi", CMDI_MSG, Index(0));
    }
    // zt-exec `new ProcessExecutor().command(cmd...)`
    if c.m == "command"
        && (c.recv_is(&["ProcessExecutor"])
            || c.obj.contains("ProcessExecutor")
            || c.low.contains("processexecutor"))
    {
        return hit("CWE-78", "otto.verifier.java.ztexec-cmdi", CMDI_MSG, All);
    }
    // NuProcess `new NuProcessBuilder(cmd).command(...)`
    if c.m == "command" && (c.recv_is(&["NuProcessBuilder"]) || c.low.contains("nuprocessbuilder"))
    {
        return hit("CWE-78", "otto.verifier.java.nuprocess-cmdi", CMDI_MSG, All);
    }
    // BouncyCastle `DigestFactory.createMD5()` / `createSHA1()`
    if is_exact_class_receiver(c.obj, "DigestFactory") && c.m_in(&["createMD5", "createSHA1"]) {
        return hit(
            "CWE-328",
            "otto.verifier.java.bouncycastle-weak-hash",
            CRYPTO_MSG,
            Unconditional,
        );
    }
    // Auth0 Java-JWT `Algorithm.none()` disables JWT signature verification.
    if is_exact_class_receiver(c.obj, "Algorithm") && c.m == "none" && c.args.is_empty() {
        return hit(
            "CWE-347",
            "otto.verifier.java.jwt-alg-none",
            "Auth0 Java-JWT Algorithm.none() accepts/signs unsigned JWT tokens.",
            Unconditional,
        );
    }
    None
}

/// Template, OS command execution, and weak crypto constructors.
pub(super) fn match_extra_constructor_sink(
    simple: &str,
    _args: &[AbstractValue],
) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, Index, Unconditional};
    match simple {
        "Template" => hit(
            "CWE-94",
            "otto.verifier.java.freemarker-ssti",
            "Tainted template source reaches a FreeMarker Template constructor.",
            All,
        ),
        "CommandLine" => hit(
            "CWE-78",
            "otto.verifier.java.commons-exec-cmdi",
            "Tainted executable reaches an Apache Commons Exec CommandLine.",
            Index(0),
        ),
        // zt-exec & NuProcess constructors
        "ProcessExecutor" => hit("CWE-78", "otto.verifier.java.ztexec-cmdi", CMDI_MSG, All),
        "NuProcessBuilder" => hit("CWE-78", "otto.verifier.java.nuprocess-cmdi", CMDI_MSG, All),
        // BouncyCastle broken hash algorithms (CWE-328, mask == 0)
        "MD5Digest" | "MD4Digest" | "MD2Digest" | "SHA1Digest" => hit(
            "CWE-328",
            "otto.verifier.java.bouncycastle-weak-hash",
            CRYPTO_MSG,
            Unconditional,
        ),
        // BouncyCastle weak / broken symmetric ciphers (CWE-327, mask == 0)
        "DESEngine" | "DESedeEngine" | "RC4Engine" | "RC2Engine" | "BlowfishEngine" => hit(
            "CWE-327",
            "otto.verifier.java.bouncycastle-weak-cipher",
            CRYPTO_MSG,
            Unconditional,
        ),
        // Apache Shiro weak hash constructors (CWE-328, mask == 0)
        "Md5Hash" | "Sha1Hash" => hit(
            "CWE-328",
            "otto.verifier.java.shiro-weak-hash",
            CRYPTO_MSG,
            Unconditional,
        ),
        _ => None,
    }
}

fn match_deser_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{Index, Receiver, Unconditional};
    // Explicit safe typed JSON deserialization exemptions: Gson and Moshi never perform
    // arbitrary polymorphic gadget-chain instantiation.
    if c.recv_is(&["Gson", "Moshi", "JsonAdapter"]) || c.low_has(&["gson", "moshi"]) {
        return None;
    }
    // Spring Security's own helper of that name only accepts classes on its list.
    if c.low_has(&["securityjackson2modules"]) {
        return None;
    }
    // Legacy `enableDefaultTyping*` is unconditionally unsafe; `activateDefaultTyping*`
    // accepts a `PolymorphicTypeValidator` at arg 0, so do NOT raise unconditional High when
    // a validator argument is present.
    if c.m_in(&["enableDefaultTyping", "enableDefaultTypingAsProperty"])
        || (c.m_in(&["activateDefaultTyping", "activateDefaultTypingAsProperty"])
            && c.args.is_empty())
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.jackson-default-typing",
            "Jackson polymorphic default typing enables gadget-chain deserialization.",
            Unconditional,
        );
    }
    if c.m == "setAutoTypeSupport" && matches!(c.args.first(), Some(AbstractValue::ConstBool(true)))
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.fastjson-autotype",
            "Fastjson autoType support enables arbitrary class deserialization.",
            Unconditional,
        );
    }
    // Genson polymorphic class metadata deserialization
    if c.m == "useClassMetadata" && matches!(c.args.first(), Some(AbstractValue::ConstBool(true))) {
        return hit(
            "CWE-502",
            "otto.verifier.java.genson-deser",
            "Genson useClassMetadata(true) enables arbitrary polymorphic class deserialization.",
            Unconditional,
        );
    }
    if c.m == "fromXML" {
        return hit(
            "CWE-502",
            "otto.verifier.java.xstream-deser",
            DESER_MSG,
            Index(0),
        );
    }
    if c.m_in(&["load", "loadAll", "loadAs"])
        && (c.recv_is(&["Yaml"]) || c.obj.contains("new Yaml(") || c.low.ends_with("yaml"))
        && !c.obj.contains("SafeConstructor")
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.snakeyaml-deser",
            DESER_MSG,
            Index(0),
        );
    }
    // ObjectInputStream, XMLDecoder, Hessian/Hessian2, Burlap, Dubbo ObjectInput
    let stream_types = [
        "ObjectInputStream",
        "XMLDecoder",
        "HessianInput",
        "Hessian2Input",
        "BurlapInput",
        "Hessian2ObjectInput",
        "JavaObjectInput",
        "FastJsonObjectInput",
    ];
    if c.m_in(&["readObject", "readUnshared"])
        && (c.recv_is(&stream_types) || contains_any(c.obj, &stream_types))
        && !c.recv_is(&["ValidatingObjectInputStream"])
        && !c.obj.contains("ValidatingObjectInputStream")
        && !c.obj.contains("ObjectInputFilter")
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.object-stream-deser",
            DESER_MSG,
            Receiver,
        );
    }
    // Jakarta JMS `ObjectMessage.getObject()` deserializes Java objects from inbound messages.
    if c.m == "getObject" && (c.recv_is(&["ObjectMessage"]) || c.low.contains("objectmessage")) {
        return hit(
            "CWE-502",
            "otto.verifier.java.jms-objectmessage-deser",
            DESER_MSG,
            Receiver,
        );
    }
    if c.m_in(&["readClassAndObject", "readObject", "readObjectOrNull"])
        && (c.recv_is(&["Kryo"]) || c.low.contains("kryo"))
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.kryo-deser",
            DESER_MSG,
            Index(0),
        );
    }
    // Flexjson `new JSONDeserializer().deserialize(json)`
    if c.m_in(&["deserialize", "deserializeInto"])
        && (c.recv_is(&["JSONDeserializer"])
            || c.obj.contains("JSONDeserializer")
            || c.low.contains("flexjson"))
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.flexjson-deser",
            DESER_MSG,
            Index(0),
        );
    }
    // Apache Shiro `DefaultSerializer.deserialize(bytes)`
    if c.m == "deserialize"
        && (c.recv_is(&["DefaultSerializer"]) || c.low.contains("defaultserializer"))
    {
        return hit(
            "CWE-502",
            "otto.verifier.java.shiro-deser",
            DESER_MSG,
            Index(0),
        );
    }
    None
}

fn match_expression_language_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{All, FirstN, Index};
    if c.m_in(&["parseExpression", "parseRaw"])
        && (c.recv_has("ExpressionParser")
            || c.obj.contains("ExpressionParser")
            || c.low.contains("parser"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.spring-spel",
            CODE_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["ELProcessor"]) || c.low.contains("elprocessor"))
        && c.m_in(&["eval", "getValue", "setValue"])
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.jakarta-el",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m == "createMethodExpression" || (c.m == "createValueExpression" && c.args.len() != 2) {
        return hit(
            "CWE-94",
            "otto.verifier.java.jakarta-el",
            CODE_MSG,
            Index(1),
        );
    }
    if (c.obj == "Ognl" || c.obj.ends_with(".Ognl"))
        && c.m_in(&["getValue", "setValue", "parseExpression", "compile"])
    {
        return hit("CWE-94", "otto.verifier.java.ognl", CODE_MSG, Index(0));
    }
    if (c.recv_is(&["OgnlUtil"]) || c.low.contains("ognlutil"))
        && c.m_in(&["getValue", "setValue", "compile", "callMethod"])
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.struts-ognl",
            CODE_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["ValueStack", "OgnlValueStack"]) || c.obj.contains("ValueStack"))
        && c.m_in(&["findValue", "findString", "setValue", "setParameter"])
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.struts-valuestack",
            CODE_MSG,
            Index(0),
        );
    }
    if c.obj.ends_with("TextParseUtil")
        && c.m_in(&["translateVariables", "translateVariablesCollection"])
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.struts-ognl",
            CODE_MSG,
            FirstN(2),
        );
    }
    if (c.obj == "MVEL" || c.obj.ends_with(".MVEL"))
        && c.m_in(&[
            "eval",
            "evalToString",
            "evalToBoolean",
            "compileExpression",
            "compileSetExpression",
        ])
    {
        return hit("CWE-94", "otto.verifier.java.mvel", CODE_MSG, Index(0));
    }
    if c.obj.ends_with("TemplateRuntime") && c.m == "eval" {
        return hit("CWE-94", "otto.verifier.java.mvel", CODE_MSG, Index(0));
    }
    if (c.recv_has("Jexl") || c.low.contains("jexl"))
        && c.m_in(&["createExpression", "createScript", "createTemplate"])
    {
        return hit("CWE-94", "otto.verifier.java.jexl", CODE_MSG, All);
    }
    None
}

fn match_script_engine_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{FirstN, Index, Last};
    let jsr223 = c.recv_is(&[
        "ScriptEngine",
        "Compilable",
        "AbstractScriptEngine",
        "NashornScriptEngine",
        "GraalJSScriptEngine",
    ]) || c.obj.contains("getEngineBy")
        || (c.low.contains("engine") && !c.low.contains("template"));
    if jsr223 && c.m == "eval" {
        return hit(
            "CWE-94",
            "otto.verifier.java.script-engine",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m == "compile" && (c.recv_is(&["Compilable"]) || c.obj.contains("Compilable")) {
        return hit(
            "CWE-94",
            "otto.verifier.java.script-engine",
            CODE_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["GroovyShell"]) || c.obj.contains("GroovyShell"))
        && c.m_in(&["evaluate", "parse", "run"])
    {
        return hit("CWE-94", "otto.verifier.java.groovy", CODE_MSG, Index(0));
    }
    if c.m == "parseClass"
        && (c.recv_is(&["GroovyClassLoader"]) || c.low.contains("groovyclassloader"))
    {
        return hit("CWE-94", "otto.verifier.java.groovy", CODE_MSG, Index(0));
    }
    if (c.obj == "Eval" || c.obj.ends_with(".Eval")) && c.m_in(&["me", "x", "xy", "xyz"]) {
        return hit("CWE-94", "otto.verifier.java.groovy", CODE_MSG, Last);
    }
    // Rhino: `evaluateString(scope, source, ...)` takes source at arg 1;
    // `compileString(source, sourceName, lineno, sd)` takes source at arg 0.
    if c.m == "evaluateString" {
        return hit("CWE-94", "otto.verifier.java.rhino", CODE_MSG, Index(1));
    }
    if c.m == "compileString" {
        return hit("CWE-94", "otto.verifier.java.rhino", CODE_MSG, Index(0));
    }
    // BeanShell (BSH) `new Interpreter().eval(code)` / `source(path)`
    if (c.recv_is(&["Interpreter"]) || c.low_has(&["bsh", "beanshell", "interpreter"]))
        && c.m_in(&["eval", "source"])
    {
        return hit("CWE-94", "otto.verifier.java.beanshell", CODE_MSG, Index(0));
    }
    // Janino `ExpressionEvaluator.cook(expr)` / `ScriptEvaluator.cook(script)`
    if (c.recv_is(&["ExpressionEvaluator", "ScriptEvaluator", "SimpleCompiler"])
        || c.low_has(&["janino", "expressionevaluator", "scriptevaluator"]))
        && c.m_in(&["cook", "createFastEvaluator"])
    {
        return hit("CWE-94", "otto.verifier.java.janino", CODE_MSG, Index(0));
    }
    // GraalJS / GraalVM Polyglot `context.eval("js", code)` / `Source.create("js", code)`
    if c.m_in(&["eval", "parse"])
        && ((c.recv_is(&["Context", "PolyglotContext"]) && c.args.len() >= 2)
            || c.low_has(&["polyglot", "graal"])
            || c.recv_is(&["PolyglotContext"]))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.graal-polyglot",
            CODE_MSG,
            FirstN(2),
        );
    }
    if is_exact_class_receiver(c.obj, "Source") && c.m_in(&["create", "newBuilder"]) {
        return hit(
            "CWE-94",
            "otto.verifier.java.graal-polyglot",
            CODE_MSG,
            Index(1),
        );
    }
    // Jython `PythonInterpreter.exec(code)` / `eval(expr)` / `execfile(path)`
    if (c.recv_is(&["PythonInterpreter"]) || c.low.contains("pythoninterpreter"))
        && c.m_in(&["exec", "eval", "execfile"])
    {
        return hit("CWE-94", "otto.verifier.java.jython", CODE_MSG, Index(0));
    }
    None
}

fn match_template_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::{Index, Last};
    if c.m == "evaluate"
        && (c.obj == "Velocity"
            || c.obj.ends_with(".Velocity")
            || c.recv_is(&["VelocityEngine", "RuntimeInstance", "RuntimeServices"])
            || c.low.contains("velocity"))
    {
        return hit("CWE-94", "otto.verifier.java.velocity-ssti", CODE_MSG, Last);
    }
    if c.m == "putTemplate" && (c.recv_is(&["StringTemplateLoader"]) || c.low.contains("loader")) {
        return hit(
            "CWE-94",
            "otto.verifier.java.freemarker-ssti",
            CODE_MSG,
            Index(1),
        );
    }
    if c.m == "getLiteralTemplate" {
        return hit(
            "CWE-94",
            "otto.verifier.java.pebble-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m_in(&["render", "renderForResult"])
        && (c.recv_is(&["Jinjava"]) || c.low.contains("jinjava"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.jinjava-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    if c.m == "createTemplate"
        && (c.recv.is_some_and(|r| r.ends_with("TemplateEngine"))
            || c.obj.contains("TemplateEngine"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.groovy-template-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    // Mustache.java / JMustache: `compile(templateSource)` is SSTI if template source is
    // tainted; `mustache.execute(writer, data)` auto-escapes HTML and is intentionally NOT a sink.
    if c.m == "compile"
        && (c.recv_is(&["MustacheFactory", "DefaultMustacheFactory", "Compiler"])
            || c.obj.contains("Mustache.compiler()")
            || c.low.contains("mustache"))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.mustache-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    // Handlebars.java `handlebars.compileInline(tainted)` (while `compile("constName")` +
    // `apply(tainted)` auto-escapes and is safe)
    if c.m == "compileInline" && (c.recv_is(&["Handlebars"]) || c.low.contains("handlebars")) {
        return hit(
            "CWE-94",
            "otto.verifier.java.handlebars-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    // Jade4J `Jade4J.render(template, model)` / `JadeConfiguration.getTemplate(name)`
    if (is_exact_class_receiver(c.obj, "Jade4J") && c.m == "render")
        || (c.m == "getTemplate" && (c.recv_is(&["JadeConfiguration"]) || c.low.contains("jade")))
    {
        return hit(
            "CWE-94",
            "otto.verifier.java.jade4j-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    // Quarkus Qute `engine.parse(template)` / `Qute.fmt(template, data)`
    if (c.m == "parse" && (c.recv_is(&["Engine"]) || c.low.contains("qute")))
        || (is_exact_class_receiver(c.obj, "Qute") && c.m == "fmt")
    {
        return hit("CWE-94", "otto.verifier.java.qute-ssti", CODE_MSG, Index(0));
    }
    // JTwig `JtwigTemplate.inlineTemplate(src)`
    if is_exact_class_receiver(c.obj, "JtwigTemplate") && c.m == "inlineTemplate" {
        return hit(
            "CWE-94",
            "otto.verifier.java.jtwig-ssti",
            CODE_MSG,
            Index(0),
        );
    }
    None
}

/// XML / XXE (CWE-611) and XPath injection (CWE-643) sinks: dom4j, JDOM2, XOM, Saxon.
fn match_xml_xpath_sink(c: &Call<'_>) -> Option<FrameworkSinkHit> {
    use SinkArgScope::Index;
    // dom4j `SAXReader.read(input)` / `DocumentHelper.parseText(xml)`
    if (c.m == "read" && (c.recv_is(&["SAXReader"]) || c.low.contains("saxreader")))
        || (is_exact_class_receiver(c.obj, "DocumentHelper") && c.m == "parseText")
    {
        return hit("CWE-611", "otto.verifier.java.dom4j-xxe", XXE_MSG, Index(0));
    }
    // JDOM2 `SAXBuilder.build(input)`
    if c.m == "build" && (c.recv_is(&["SAXBuilder"]) || c.low.contains("saxbuilder")) {
        return hit("CWE-611", "otto.verifier.java.jdom2-xxe", XXE_MSG, Index(0));
    }
    // XOM `new nu.xom.Builder().build(input)` (requires non-empty args so 0-arg builders never match)
    if c.m == "build"
        && !c.args.is_empty()
        && (c.low.contains("xom")
            || c.obj.contains("nu.xom.Builder")
            || (c.recv_is(&["Builder"]) && c.low.contains("xml")))
    {
        return hit("CWE-611", "otto.verifier.java.xom-xxe", XXE_MSG, Index(0));
    }
    // Saxon XPath / XSLT compilers
    if (c.recv_is(&["XPathCompiler"]) || c.low.contains("xpathcompiler"))
        && c.m_in(&["compile", "evaluate", "evaluateSingle"])
    {
        return hit(
            "CWE-643",
            "otto.verifier.java.saxon-xpathi",
            XPATH_MSG,
            Index(0),
        );
    }
    if (c.recv_is(&["XsltCompiler"]) || c.low.contains("xsltcompiler")) && c.m == "compile" {
        return hit(
            "CWE-611",
            "otto.verifier.java.saxon-xslt-xxe",
            XXE_MSG,
            Index(0),
        );
    }
    None
}
