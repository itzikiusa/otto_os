//! Java constructors and methods that are dangerous with untrusted text.

use super::*;

impl<'a> MethodEvaluator<'a> {
    /// Parsers whose safety depends on how they were set up. True when the call is settled.
    pub(super) fn check_parser_sink(
        &mut self,
        line: u64,
        obj_txt: &str,
        recv_class: Option<&str>,
        mname: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
    ) -> bool {
        // 11b. Stateful JDK XXE (CWE-611): track DocumentBuilderFactory / SAXParserFactory /
        //      XMLInputFactory hardening (`disallow-doctype-decl`, `ACCESS_EXTERNAL_DTD`, etc.)
        //      so unhardened `.parse(...)` / `createXMLStreamReader(...)` fires CWE-611 while
        //      hardened factories stay clean and refute Stage-1 FPs.
        // Flexjson with a concrete target class (argument, factory or `use(null, X.class)`) builds
        // only that class.
        if matches!(mname, "deserialize" | "deserializeInto")
            && (recv_class == Some("JSONDeserializer") || obj_txt.contains("JSONDeserializer"))
        {
            let target = arg_list
                .and_then(|al| al.named_child(1))
                .map_or("", |n| self.text(n));
            let concrete = |t: &str| {
                (t.ends_with(".class") && t != "Object.class") || t.contains("ObjectFactory(")
            };
            let root_use = obj_txt
                .split(".use(null,")
                .nth(1)
                .and_then(|rest| rest.split(')').next())
                .is_some_and(|t| concrete(t.trim()));
            if mname == "deserializeInto" || concrete(target) || root_use {
                return true;
            }
        }
        // dom4j, JDOM2 and SAX readers are hardened on the reader itself.
        if matches!(mname, "read" | "build" | "parse")
            && matches!(recv_class, Some("SAXReader" | "SAXBuilder" | "XMLReader"))
            && self.xxe_factories.is_safe(obj_txt.trim())
        {
            self.record_sink_args(
                line,
                CWE_MASK_XXE,
                &[AbstractValue::Sanitized(CWE_MASK_XXE)],
            );
            return true;
        }
        let is_jdk_xml_parse = (mname == "parse"
            && (matches!(recv_class, Some("DocumentBuilder" | "SAXParser"))
                || obj_txt.contains("newDocumentBuilder")
                || obj_txt.contains("newSAXParser")))
            || (matches!(mname, "createXMLStreamReader" | "createXMLEventReader")
                && (matches!(recv_class, Some("XMLInputFactory" | "WstxInputFactory"))
                    || obj_txt.contains("XMLInputFactory")));
        if is_jdk_xml_parse {
            let root = obj_txt.split(['.', '(']).next().unwrap_or(obj_txt).trim();
            if (!root.is_empty() && self.xxe_factories.is_safe(root))
                || is_secure_xml_factory(obj_txt)
            {
                self.record_sink_args(
                    line,
                    CWE_MASK_XXE,
                    &[AbstractValue::Sanitized(CWE_MASK_XXE)],
                );
            } else if let Some(first_arg) = args.first() {
                self.record_sink_args(line, CWE_MASK_XXE, std::slice::from_ref(first_arg));
                if first_arg.is_tainted_for(CWE_MASK_XXE) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-611",
                        rule_id: "otto.verifier.java.xxe",
                        message:
                            "Untrusted XML reaches JDK parser without XXE/DOCTYPE protections.",
                    });
                }
            }
            return true;
        }

        // 11c. SnakeYAML safe-constructor tracking: `new Yaml(new SafeConstructor(...))`
        //      is provably safe for `load`/`loadAll`/`loadAs` (never CWE-502).
        if matches!(mname, "load" | "loadAll" | "loadAs")
            && (recv_class == Some("Yaml") || obj_txt.to_ascii_lowercase().ends_with("yaml"))
        {
            let root = obj_txt.split(['.', '(']).next().unwrap_or(obj_txt).trim();
            if !root.is_empty() && self.xxe_factories.is_safe_yaml(root) {
                self.record_sink_args(
                    line,
                    CWE_MASK_DESER,
                    &[AbstractValue::Sanitized(CWE_MASK_DESER)],
                );
                return true;
            }
        }
        false
    }

    pub(super) fn check_constructor_sink(
        &mut self,
        line: u64,
        ctor_ty: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) {
        if !self.reports {
            return;
        }
        self.check_config_constructor(line, ctor_ty, arg_list, args);
        self.check_fixed_key(line, ctor_ty, arg_list, env);
        self.check_password_constructor(line, ctor_ty, arg_list, args);
        if matches!(
            ctor_ty,
            "File" | "FileInputStream" | "FileOutputStream" | "FileReader" | "FileWriter"
        ) {
            if ctor_ty == "File" && self.is_name_lookup(arg_list) {
                return;
            }
            if self.is_file_descriptor(arg_list) {
                self.record_sink_args(line, CWE_MASK_PATH, &[AbstractValue::Clean]);
                return;
            }
            if self.is_fixed_file_of_handle(arg_list, args, env) {
                self.record_sink_args(line, CWE_MASK_PATH, &[AbstractValue::Unknown]);
                return;
            }
            let inside = super::super::url_safety::joined_path(args);
            let args = inside.as_ref().map_or(args, std::slice::from_ref);
            self.record_sink_args(line, CWE_MASK_PATH, args);
            if args.iter().any(|v| v.is_tainted_for(CWE_MASK_PATH))
                && !(ctor_ty == "File"
                    && (self.is_only_named(arg_list) || self.is_checked_next(arg_list)))
            {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-22",
                    rule_id: "otto.verifier.java.path-traversal",
                    message: "Tainted data reaches a filesystem path constructor.",
                });
            }
        } else if ctor_ty == "ProcessBuilder" {
            if self.is_fixed_command(arg_list, args, env) {
                self.record_sink_args(
                    line,
                    CWE_MASK_CMDI,
                    &[AbstractValue::Sanitized(CWE_MASK_CMDI)],
                );
                return;
            }
            self.record_sink_args(line, CWE_MASK_CMDI, args);
            if args.iter().any(|v| v.is_tainted_for(CWE_MASK_CMDI)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-78",
                    rule_id: "otto.verifier.java.command-injection",
                    message: "Tainted data reaches ProcessBuilder command execution.",
                });
            }
            return;
        }
        if ctor_ty == "RedirectView" && self.is_unused_view(arg_list) {
            return;
        }
        if self.check_typed_constructor(line, ctor_ty, arg_list, args, env) {
            return;
        }
        if let Some(hit) =
            super::super::frameworks::java::match_framework_constructor_sink(ctor_ty, args)
        {
            self.record_framework_sink_hit(line, hit, None, arg_list, args, env);
        }
    }

    pub(super) fn record_framework_sink_hit(
        &mut self,
        line: u64,
        hit: super::super::frameworks::FrameworkSinkHit,
        recv: Option<&AbstractValue>,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) {
        if hit.scope == super::super::frameworks::SinkArgScope::Unconditional {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: hit.cwe,
                rule_id: hit.rule_id,
                message: hit.message,
            });
            return;
        }
        let relevant = hit.relevant_args(recv, args);
        if relevant.is_empty() {
            return;
        }
        if hit.mask != 0 {
            self.record_sink_args(line, hit.mask, &relevant);
        }
        if hit.is_tainted(&relevant) {
            // Suppress noisy SSRF augmentation on fixed-host URL prefixes (e.g.
            // `"https://api.x/users/" + id`); mask is 0 so Stage-1 findings are never refuted.
            if hit.cwe == "CWE-918" && self.is_fixed_host_ssrf(hit.scope, arg_list, args, env) {
                return;
            }
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: hit.cwe,
                rule_id: hit.rule_id,
                message: hit.message,
            });
        }
    }

    pub(super) fn is_fixed_host_ssrf(
        &self,
        scope: super::super::frameworks::SinkArgScope,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) -> bool {
        use super::super::frameworks::{java::is_fixed_host_url_prefix, SinkArgScope};
        let url_idx = match scope {
            SinkArgScope::Index(i) | SinkArgScope::From(i) => i,
            SinkArgScope::All | SinkArgScope::FirstN(_) => 0,
            SinkArgScope::Last => args.len().saturating_sub(1),
            SinkArgScope::Receiver | SinkArgScope::Unconditional => return false,
        };
        if let Some(AbstractValue::ConstStr(s)) = args.get(url_idx) {
            return !s.contains('{') || is_fixed_host_url_prefix(s);
        }
        let Some(arg_node) = arg_list.and_then(|al| al.named_child(url_idx as u32)) else {
            return false;
        };
        self.leading_const_str_prefix(arg_node, env, 0)
            .is_some_and(|(prefix, _)| is_fixed_host_url_prefix(&prefix))
    }

    pub(super) fn leading_const_str_prefix(
        &self,
        node: Node<'a>,
        env: &Env,
        depth: u8,
    ) -> Option<(String, bool)> {
        if depth >= MAX_GUARD_DEPTH {
            return None;
        }
        match node.kind() {
            "parenthesized_expression" => {
                self.leading_const_str_prefix(node.named_child(0)?, env, depth + 1)
            }
            "string_literal" | "text_block" => {
                parse_java_string(self.text(node)).map(|s| (s, true))
            }
            "identifier" => match env.get_var(self.text(node)) {
                AbstractValue::ConstStr(s) => Some((s, true)),
                _ => None,
            },
            "binary_expression"
                if node.child_by_field_name("operator").map(|n| self.text(n)) == Some("+") =>
            {
                let (lp, l_const) = self.leading_const_str_prefix(
                    node.child_by_field_name("left")?,
                    env,
                    depth + 1,
                )?;
                if l_const {
                    if let Some((rp, r_const)) = self.leading_const_str_prefix(
                        node.child_by_field_name("right")?,
                        env,
                        depth + 1,
                    ) {
                        return Some((format!("{lp}{rp}"), r_const));
                    }
                }
                Some((lp, false))
            }
            _ => None,
        }
    }

    /// `out.println(x)` with `out = new PrintWriter(new FileWriter(f))`, or in a file that makes its
    /// writers itself and answers no request.
    fn writes_a_file(&self, arg_list: Option<Node<'a>>) -> bool {
        let Some(writer) = arg_list
            .and_then(|al| al.parent())
            .and_then(|call| call.child_by_field_name("object"))
            .filter(|o| o.kind() == "identifier")
        else {
            return false;
        };
        let is_opened_here = self
            .nearest_value(writer)
            .or_else(|| self.resource_value(writer))
            .map(|made| self.text(made))
            .is_some_and(|made| {
                made.starts_with("new PrintWriter(\"") || made.contains("new File")
            });
        let answers = ["Exchange", "Jsp", "Response", "ervlet"]
            .iter()
            .any(|word| self.source.contains(word));
        is_opened_here || (!answers && self.source.contains("new PrintWriter("))
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_method_sink(
        &mut self,
        line: u64,
        obj_txt: &str,
        recv_class: Option<&str>,
        mname: &str,
        recv_val: &AbstractValue,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) {
        if self.track_xml_config(obj_txt, recv_class, mname, arg_list, args) || !self.reports {
            return;
        }
        self.check_config_call(line, recv_class, mname, recv_val, arg_list, args, env);
        if self.is_harmless_call(line, obj_txt, recv_class, mname, recv_val, arg_list, args) {
            return;
        }
        if self.check_typed_call(
            line, obj_txt, recv_class, mname, recv_val, arg_list, args, env,
        ) {
            return;
        }

        // 1. Weak hash via JCA MessageDigest.getInstance(alg) (including `.properties` lookup).
        if mname == "getInstance"
            && (obj_txt.ends_with("MessageDigest") || recv_class == Some("MessageDigest"))
        {
            if let Some(AbstractValue::ConstStr(alg)) = args.first() {
                if is_weak_hash_algorithm(alg) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-328",
                        rule_id: "otto.verifier.java.weak-hash-config",
                        message:
                            "MessageDigest.getInstance uses a weak cryptographic hash algorithm.",
                    });
                }
            }
            return;
        }

        // 2. Trust Boundary Violation (CWE-501): HttpSession.setAttribute(key, val) / putValue(key, val)
        if matches!(mname, "setAttribute" | "putValue")
            && (recv_class == Some("HttpSession")
                || obj_txt.contains("getSession")
                || obj_txt.to_ascii_lowercase().contains("session"))
        {
            let relevant: Vec<AbstractValue> = args.iter().take(2).cloned().collect();
            self.record_sink_args(line, CWE_MASK_TRUST, &relevant);
            if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_TRUST)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-501",
                    rule_id: "otto.verifier.java.trust-boundary-session",
                    message: "Untrusted input is stored in HttpSession attributes.",
                });
            }
            return;
        }

        // 3. Path Traversal (CWE-22): java.nio.file.Paths.get / Path.of / Path.resolve / Files.*
        //    Record ALL arguments on path builders so Stage-1 findings are never falsely refuted,
        //    and emit augmented CWE-22 findings on actual `Files.*` filesystem I/O sinks (so
        //    `Path p = Paths.get(...).normalize(); if (!p.startsWith(...)) throw; Files.readAllBytes(p);`
        //    never false-positives before the containment guard!).
        let is_nio_path_builder = (matches!(mname, "get" | "of")
            && (obj_txt.ends_with("Paths") || obj_txt.ends_with("Path")))
            || (mname == "resolve"
                && (recv_class == Some("Path")
                    || obj_txt.contains("Paths.get")
                    || obj_txt.contains("Path.of")
                    || obj_txt.contains("toPath")));
        let is_nio_files_io = matches!(
            mname,
            "newInputStream"
                | "newOutputStream"
                | "readAllBytes"
                | "readString"
                | "readAllLines"
                | "lines"
                | "newBufferedReader"
                | "newBufferedWriter"
                | "write"
                | "writeString"
                | "delete"
                | "deleteIfExists"
                | "copy"
                | "move"
                | "createFile"
                | "createDirectories"
                | "createDirectory"
                | "createLink"
                | "createSymbolicLink"
                | "createTempDirectory"
                | "createTempFile"
                | "walk"
                | "list"
        ) && obj_txt.ends_with("Files");
        if is_nio_path_builder || is_nio_files_io {
            let args = if is_nio_files_io {
                self.path_args(mname, arg_list, args, env)
            } else {
                args.to_vec()
            };
            let args = args.as_slice();
            self.record_sink_args(line, CWE_MASK_PATH, args);
            if is_nio_files_io && args.iter().any(|v| v.is_tainted_for(CWE_MASK_PATH)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-22",
                    rule_id: "otto.verifier.java.nio-path-traversal",
                    message: "Tainted path reaches java.nio.file API.",
                });
            }
            return;
        }

        // 4. XSS (CWE-79): HttpServletResponse writer/outputstream print*/write/format/printf.
        if matches!(
            mname,
            "print" | "println" | "write" | "format" | "printf" | "append"
        ) && (matches!(
            recv_class,
            Some("PrintWriter" | "ServletOutputStream" | "JspWriter")
        ) || obj_txt.contains("getWriter")
            || obj_txt.contains("getOutputStream"))
        {
            if recv_class == Some("PrintWriter") && self.writes_a_file(arg_list) {
                return;
            }
            if env.is_plain_response(obj_txt) {
                self.record_sink_args(
                    line,
                    CWE_MASK_XSS,
                    &[AbstractValue::Sanitized(CWE_MASK_XSS)],
                );
                return;
            }
            self.record_sink_args(line, CWE_MASK_XSS, args);
            if args.iter().any(|v| v.is_tainted_for(CWE_MASK_XSS)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-79",
                    rule_id: "otto.verifier.java.servlet-xss",
                    message: "Tainted data is written directly to the HTTP response.",
                });
            }
            return;
        }

        // 5. SQL Injection (CWE-89): Statement / Connection / JdbcTemplate SQL execution (arg 0 is SQL).
        //    Guard generic `.execute(...)` so HTTP clients (`httpClient.execute(...)`) are not
        //    misclassified as SQL sinks.
        let low_obj_cell = std::cell::OnceCell::<String>::new();
        let low_obj = || {
            low_obj_cell
                .get_or_init(|| obj_txt.to_ascii_lowercase())
                .as_str()
        };
        let is_sql_call = matches!(
            mname,
            "executeQuery" | "executeUpdate" | "addBatch" | "prepareStatement" | "prepareCall"
        ) || (mname == "execute" && {
            let is_http_or_executor = recv_class.is_some_and(|c| {
                c.contains("Http") || c.contains("Client") || c.contains("Executor")
            }) || low_obj().contains("http")
                || low_obj().contains("client")
                || low_obj().contains("executor");
            !is_http_or_executor
                && (recv_class.is_some_and(|c| {
                    c.contains("Statement") || c.contains("Jdbc") || c.contains("Connection")
                }) || low_obj().contains("stmt")
                    || low_obj().contains("statement")
                    || low_obj().contains("jdbc")
                    || low_obj() == "st"
                    || low_obj() == "s")
        }) || (matches!(
            mname,
            "query" | "queryForObject" | "queryForList" | "queryForRowSet" | "update"
        ) && !low_obj().contains(".sql(")
            && (low_obj().contains("jdbc") || recv_class.is_some_and(|c| c.contains("Jdbc"))));
        if is_sql_call {
            if let Some(sql_arg) = args.first() {
                self.record_sink_args(line, CWE_MASK_SQLI, std::slice::from_ref(sql_arg));
                if sql_arg.is_tainted_for(CWE_MASK_SQLI) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-89",
                        rule_id: "otto.verifier.java.sql-injection",
                        message: "Tainted SQL statement reaches database execution.",
                    });
                }
            }
            return;
        }

        // 6. OS Command Injection (CWE-78): Runtime.exec (arg 0 cmd + arg 1 envp) / ProcessBuilder.command.
        if (mname == "exec" && (obj_txt.contains("Runtime") || recv_class == Some("Runtime")))
            || (mname == "command" && recv_class == Some("ProcessBuilder"))
        {
            // `exec(String, String[])`: a second argument is the environment, not the command.
            let is_list = mname == "command"
                || arg_list
                    .and_then(|al| al.named_child(0))
                    .is_some_and(|n| n.kind() == "array_creation_expression");
            if is_list && self.is_fixed_command(arg_list, args, env) {
                self.record_sink_args(
                    line,
                    CWE_MASK_CMDI,
                    &[AbstractValue::Sanitized(CWE_MASK_CMDI)],
                );
                return;
            }
            let relevant: Vec<AbstractValue> = if mname == "exec" {
                args.iter().take(2).cloned().collect()
            } else {
                args.to_vec()
            };
            self.record_sink_args(line, CWE_MASK_CMDI, &relevant);
            if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_CMDI)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-78",
                    rule_id: "otto.verifier.java.command-injection",
                    message: "Tainted command reaches OS process execution.",
                });
            }
            return;
        }

        // 7. LDAP Injection (CWE-90): DirContext / LdapContext .search (arg 0 base, arg 1 filter).
        if mname == "search"
            && (recv_class.is_some_and(|c| {
                matches!(
                    c,
                    "DirContext" | "InitialDirContext" | "LdapContext" | "InitialLdapContext"
                )
            }) || low_obj().contains("dircontext")
                || low_obj().contains("ldap"))
        {
            let relevant: Vec<AbstractValue> = args.iter().take(2).cloned().collect();
            self.record_sink_args(line, CWE_MASK_LDAPI, &relevant);
            if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_LDAPI)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-90",
                    rule_id: "otto.verifier.java.ldap-injection",
                    message: "Tainted filter reaches LDAP directory search.",
                });
            }
            return;
        }

        // 8. XPath Injection (CWE-643): XPath.compile / evaluate (arg 0 is the XPath expression).
        if matches!(mname, "compile" | "evaluate")
            && (recv_class == Some("XPath") || low_obj().contains("xpath"))
        {
            if let Some(expr_arg) = args.first() {
                self.record_sink_args(line, CWE_MASK_XPATHI, std::slice::from_ref(expr_arg));
                if expr_arg.is_tainted_for(CWE_MASK_XPATHI) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-643",
                        rule_id: "otto.verifier.java.xpath-injection",
                        message: "Tainted expression reaches XPath evaluation.",
                    });
                }
            }
            return;
        }

        // 9. HttpServletResponse.sendError(statusCode, msg): servlet containers escape the message
        //    in their error page, so it is recorded but not reported.
        if mname == "sendError"
            && (recv_class == Some("HttpServletResponse")
                || low_obj().contains("response")
                || low_obj().contains("resp"))
        {
            if let Some(msg_arg) = args.get(1) {
                self.record_sink_args(line, CWE_MASK_XSS, std::slice::from_ref(msg_arg));
            }
            return;
        }

        // 10. HTTP Response Splitting / CRLF Injection (CWE-113): addHeader, setHeader, addCookie.
        if matches!(mname, "addHeader" | "setHeader" | "addCookie")
            && (recv_class == Some("HttpServletResponse")
                || low_obj().contains("response")
                || low_obj().contains("resp"))
        {
            let relevant: Vec<AbstractValue> = if mname == "addCookie" {
                args.iter().take(1).cloned().collect()
            } else {
                args.iter().take(2).cloned().collect()
            };
            self.record_sink_args(line, CWE_MASK_CRLF, &relevant);
            if relevant.iter().any(|v| v.is_tainted_for(CWE_MASK_CRLF)) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-113",
                    rule_id: "otto.verifier.java.http-response-splitting",
                    message: "Tainted header or cookie value reaches HTTP response without CRLF encoding.",
                });
            }
            return;
        }

        // 11. Open Redirect (CWE-601): HttpServletResponse.sendRedirect(location).
        if mname == "sendRedirect"
            && (recv_class == Some("HttpServletResponse")
                || low_obj().contains("response")
                || low_obj().contains("resp"))
        {
            let own_page = self
                .starts_on_this_page(arg_list)
                .then_some(AbstractValue::Sanitized(CWE_MASK_REDIRECT));
            if let Some(loc_arg) = own_page.as_ref().or(args.first()) {
                self.record_sink_args(line, CWE_MASK_REDIRECT, std::slice::from_ref(loc_arg));
                if loc_arg.is_tainted_for(CWE_MASK_REDIRECT) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-601",
                        rule_id: "otto.verifier.java.open-redirect",
                        message: "Tainted URL reaches HttpServletResponse.sendRedirect.",
                    });
                }
            }
            return;
        }

        if self.check_parser_sink(line, obj_txt, recv_class, mname, arg_list, args) {
            return;
        }

        // 12. Declarative Java framework catalog (21+ web/ORM/DB/NoSQL/template/HTTP frameworks).
        if let Some(hit) =
            super::super::frameworks::java::match_framework_sink(obj_txt, recv_class, mname, args)
        {
            self.record_framework_sink_hit(line, hit, Some(recv_val), arg_list, args, env);
        }
    }
}
