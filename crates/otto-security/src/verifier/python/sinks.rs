//! Python calls that are dangerous with untrusted text.

use super::super::go_safety::is_session_cookie;
use super::*;

const HTTPONLY_RULE: &str = "otto.verifier.python.cookie-httponly-disabled";

/// `SESSION_COOKIE_HTTPONLY = False` in Flask and Django settings, also as `config["…"]` and as an
/// argument of `config.update(…)`. Quiet when the file also sets it another way, and for settings
/// of tests and debug runs.
pub(super) fn cookie_settings(root: Node<'_>, source: &str) -> Vec<SinkObservation> {
    const SETTING: &str = "SESSION_COOKIE_HTTPONLY";
    let mut found = Vec::new();
    if !source.contains(SETTING) {
        return found;
    }
    let text = |n: Node<'_>| source.get(n.byte_range()).unwrap_or("").trim();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        stack.extend(node.named_children(&mut node.walk()));
        let (target, value) = match node.kind() {
            "assignment" => ("left", "right"),
            "keyword_argument" => ("name", "value"),
            "pair" => ("key", "value"),
            _ => continue,
        };
        let (Some(target), Some(value)) = (
            node.child_by_field_name(target),
            node.child_by_field_name(value),
        ) else {
            continue;
        };
        let is_setting = text(target)
            .trim_end_matches(['"', '\'', ']'])
            .strip_suffix(SETTING)
            .is_some_and(|before| !before.ends_with(|c: char| c.is_alphanumeric() || c == '_'));
        if !is_setting {
            continue;
        }
        if text(value) != "False" {
            return Vec::new();
        }
        if !is_for_development(node, source) {
            found.push(SinkObservation {
                line: node.start_position().row as u64 + 1,
                cwe: "CWE-1004",
                rule_id: HTTPONLY_RULE,
                message:
                    "SESSION_COOKIE_HTTPONLY is off, so page scripts can read the session cookie.",
            });
        }
    }
    found
}

/// `CORS_ALLOW_ALL_ORIGINS = True` together with `CORS_ALLOW_CREDENTIALS = True` in Django settings.
/// Quiet when one of them is set twice, since the later one counts.
pub(super) fn cors_settings(root: Node<'_>, source: &str) -> Vec<SinkObservation> {
    let mut found = Vec::new();
    if !source.contains("CORS_ALLOW_CREDENTIALS") {
        return found;
    }
    let text = |n: Option<Node<'_>>| n.and_then(|n| source.get(n.byte_range())).unwrap_or("");
    // The one line at the top of the file that switches the setting on.
    let switched_on = |names: &[&str]| -> Option<u64> {
        let mut line = None;
        let set = source.lines().filter(|l| {
            let name = l.trim_start().split([' ', '=', ':']).next();
            name.is_some_and(|n| names.contains(&n))
        });
        if set.count() != 1 {
            return None;
        }
        let mut c = root.walk();
        for node in root.named_children(&mut c) {
            let Some(set) = node.named_child(0).filter(|n| n.kind() == "assignment") else {
                continue;
            };
            if names.contains(&text(set.child_by_field_name("left")))
                && text(set.child_by_field_name("right")) == "True"
            {
                line = Some(node.start_position().row as u64 + 1);
            }
        }
        line
    };
    let all = switched_on(&["CORS_ALLOW_ALL_ORIGINS", "CORS_ORIGIN_ALLOW_ALL"]);
    if let (Some(line), Some(_)) = (all, switched_on(&["CORS_ALLOW_CREDENTIALS"])) {
        found.push(SinkObservation {
            line,
            cwe: "CWE-942",
            rule_id: "otto.verifier.python.cors-any-origin",
            message: "Any website can read answers to requests that carry the user's cookies.",
        });
    }
    found
}

/// Inside `class TestConfig`, `if DEBUG:` or a function for tests.
fn is_for_development(node: Node<'_>, source: &str) -> bool {
    let mut cur = node;
    while let Some(parent) = cur.parent() {
        let label = match parent.kind() {
            "class_definition" | "function_definition" => parent.child_by_field_name("name"),
            "if_statement" | "elif_clause" => parent.child_by_field_name("condition"),
            _ => None,
        };
        let label = label.and_then(|n| source.get(n.byte_range())).unwrap_or("");
        let label = label.to_ascii_lowercase();
        if ["debug", "test", "dev", "local"]
            .iter()
            .any(|word| label.contains(word))
        {
            return true;
        }
        cur = parent;
    }
    false
}

impl<'a> PyEvaluator<'a> {
    /// Detects Python TLS certificate verification bypasses (CWE-295):
    /// - `requests.*(..., verify=False)` / `httpx.*(..., verify=False)` / `session.*(..., verify=False)`
    /// - `ssl._create_unverified_context(...)`
    /// - `urllib3` `PoolManager(..., cert_reqs='CERT_NONE')` / `HTTPSConnectionPool(..., cert_reqs='CERT_NONE')`
    /// - `aiohttp` `ssl=False`
    pub(super) fn check_py_tls_bypass(
        &mut self,
        line: u64,
        func_txt: &str,
        obj_txt: &str,
        mname: &str,
        kw_args: &HashMap<String, AbstractValue>,
        kw_raw: &HashMap<String, String>,
    ) {
        let verify_false = matches!(kw_args.get("verify"), Some(AbstractValue::ConstBool(false)))
            || kw_raw.get("verify").is_some_and(|r| r.trim() == "False");
        if verify_false {
            let resolved_obj = self.resolve_imported_prefix(obj_txt);
            let obj_lower = obj_txt.to_ascii_lowercase();
            let http_ctx = matches!(
                resolved_obj.as_str(),
                "requests" | "requests.api" | "httpx" | "aiohttp"
            ) || obj_lower.contains("requests")
                || obj_lower.contains("httpx")
                || obj_lower.contains("session")
                || obj_lower.contains("client")
                || self
                    .imports
                    .iter()
                    .any(|i| i.contains("requests") || i.contains("httpx"));
            if http_ctx {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-295",
                    rule_id: "otto.verifier.python.insecure-tls",
                    message: "TLS certificate verification disabled via verify=False.",
                });
                return;
            }
        }

        let resolved_func = if obj_txt.is_empty() {
            self.import_bindings
                .get(func_txt)
                .cloned()
                .unwrap_or_else(|| func_txt.to_owned())
        } else {
            format!("{}.{mname}", self.resolve_imported_prefix(obj_txt))
        };
        if resolved_func == "ssl._create_unverified_context"
            || mname == "_create_unverified_context"
        {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-295",
                rule_id: "otto.verifier.python.insecure-tls",
                message:
                    "TLS certificate verification disabled via ssl._create_unverified_context.",
            });
            return;
        }

        if let Some(cert_reqs) = kw_raw.get("cert_reqs") {
            let cleaned = cert_reqs.trim().trim_matches(['\'', '"']);
            if cleaned == "CERT_NONE" || cleaned.ends_with(".CERT_NONE") {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-295",
                    rule_id: "otto.verifier.python.insecure-tls",
                    message: "TLS certificate verification disabled via cert_reqs='CERT_NONE'.",
                });
                return;
            }
        }

        let ssl_false = matches!(kw_args.get("ssl"), Some(AbstractValue::ConstBool(false)))
            || kw_raw.get("ssl").is_some_and(|r| r.trim() == "False");
        if ssl_false && self.imports.iter().any(|i| i.contains("aiohttp")) {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-295",
                rule_id: "otto.verifier.python.insecure-tls",
                message: "TLS certificate verification disabled via aiohttp ssl=False.",
            });
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_py_builtin_sink(
        &mut self,
        line: u64,
        func_txt: &str,
        obj_txt: &str,
        mname: &str,
        recv_val: &AbstractValue,
        pos_args: &[AbstractValue],
        kw_args: &HashMap<String, AbstractValue>,
        kw_raw: &HashMap<String, String>,
    ) -> bool {
        // 1. Path traversal (CWE-22): `open` / `codecs.open` / `io.open`, plus `Path` I/O methods
        //    (`read_text`, `read_bytes`, `write_text`, `write_bytes`, `p.open()`). `Path(...)`
        //    itself is a taint-carrying path builder value, NOT a sink!
        if func_txt == "open" || func_txt == "codecs.open" || func_txt == "io.open" {
            if !pos_args.is_empty() {
                self.record_sink_args(line, CWE_MASK_PATH, pos_args);
                if pos_args.iter().any(|p| p.is_tainted_for(CWE_MASK_PATH)) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-22",
                        rule_id: "otto.verifier.python.path-traversal",
                        message: "Tainted path reaches filesystem open API.",
                    });
                }
            }
            return true;
        }
        if !obj_txt.is_empty()
            && matches!(
                mname,
                "read_text" | "read_bytes" | "write_text" | "write_bytes" | "open"
            )
            && !matches!(
                obj_txt,
                "codecs"
                    | "io"
                    | "os"
                    | "urllib"
                    | "webbrowser"
                    | "aiofiles"
                    | "gzip"
                    | "bz2"
                    | "lzma"
                    | "tarfile"
                    | "shelve"
                    | "dbm"
                    | "wave"
            )
        {
            self.record_sink_args(line, CWE_MASK_PATH, std::slice::from_ref(recv_val));
            if recv_val.is_tainted_for(CWE_MASK_PATH) {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-22",
                    rule_id: "otto.verifier.python.path-traversal",
                    message: "Tainted pathlib.Path reaches filesystem I/O API.",
                });
            }
            return true;
        }

        // 2. Command Injection (CWE-78): os.system / os.popen / subprocess.*
        //    When `subprocess.run`/`Popen`/`call` receives a list whose first element is a fixed
        //    non-shell executable (e.g. `["/bin/ls", "-la", folder]`) and `shell` is NOT True,
        //    no shell parses the arguments so it is immune to command injection.
        if matches!(func_txt, "os.system" | "os.popen")
            || (obj_txt == "subprocess"
                && matches!(
                    mname,
                    "run" | "Popen" | "call" | "check_call" | "check_output" | "getoutput"
                ))
        {
            if let Some(cmd) = pos_args.first() {
                let shell_on = matches!(kw_args.get("shell"), Some(AbstractValue::ConstBool(true)))
                    || kw_raw.get("shell").is_some_and(|r| r.trim() == "True");
                let safe_fixed_argv = obj_txt == "subprocess"
                    && mname != "getoutput"
                    && !shell_on
                    && kw_raw.get("#0").is_some_and(|raw| {
                        let trimmed = raw.trim();
                        if !self.analysis.incomplete && self.safe_argv_tuple_vars.contains(trimmed)
                        {
                            return true;
                        }
                        if !trimmed.starts_with('[') || !trimmed.ends_with(']') {
                            return false;
                        }
                        let inner = trimmed[1..trimmed.len() - 1].trim();
                        let first = inner.split(',').next().unwrap_or("").trim();
                        if !self.analysis.incomplete {
                            if let Some(splat_var) = first.strip_prefix('*').map(str::trim) {
                                if self.safe_argv_list_vars.contains(splat_var) {
                                    return true;
                                }
                            }
                        }
                        crate::verifier::frameworks::literal_text(first).is_some_and(|prog| {
                            !crate::verifier::frameworks::runs_its_arguments(&prog)
                        })
                    });
                if safe_fixed_argv {
                    self.record_sink_args(line, CWE_MASK_CMDI, &[AbstractValue::Clean]);
                } else {
                    self.record_sink_args(line, CWE_MASK_CMDI, std::slice::from_ref(cmd));
                    if cmd.is_tainted_for(CWE_MASK_CMDI) {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-78",
                            rule_id: "otto.verifier.python.command-injection",
                            message: "Tainted command reaches OS process execution.",
                        });
                    }
                }
            }
            return true;
        }

        // 3. Code Injection (CWE-94/95): eval / exec
        if matches!(func_txt, "eval" | "exec") {
            if let Some(code) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_CODE, std::slice::from_ref(code));
                if code.is_tainted_for(CWE_MASK_CODE) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-94",
                        rule_id: "otto.verifier.python.code-injection",
                        message: "Tainted input reaches dynamic Python eval()/exec().",
                    });
                }
            }
            return true;
        }

        // 4. Deserialization (CWE-502): pickle.loads / yaml.load / marshal.loads
        let is_safe_loader_raw = |raw: &str| {
            raw.contains("SafeLoader")
                || raw.contains("CSafeLoader")
                || raw.contains("BaseLoader")
                || raw.contains("CBaseLoader")
        };
        let safe_yaml_loader = kw_raw.get("Loader").is_some_and(|r| is_safe_loader_raw(r))
            || kw_raw.get("#1").is_some_and(|r| is_safe_loader_raw(r));
        if matches!(
            func_txt,
            "pickle.loads"
                | "pickle.load"
                | "_pickle.loads"
                | "_pickle.load"
                | "cPickle.loads"
                | "cPickle.load"
                | "dill.loads"
                | "dill.load"
                | "marshal.loads"
                | "marshal.load"
        ) || (func_txt == "yaml.load" && !safe_yaml_loader)
        {
            if let Some(data) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_DESER, std::slice::from_ref(data));
                if data.is_tainted_for(CWE_MASK_DESER) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-502",
                        rule_id: "otto.verifier.python.unsafe-deserialization",
                        message: "Untrusted data reaches unsafe Python deserialization.",
                    });
                }
            }
            return true;
        }

        // 5. XPath Injection (CWE-643): lxml.etree.XPath(q) / .xpath(q)
        //    (SQL `execute`/`executemany` and `redirect` are handled by `frameworks::python`
        //    so `executor.execute(...)` exemptions and keyword arguments work cleanly.)
        let elementpath = matches!(mname, "select" | "iter_select")
            && self.resolve_imported_prefix(obj_txt) == "elementpath";
        if matches!(mname, "XPath" | "xpath" | "ETXPath" | "xpathEval") || elementpath {
            if let Some(q) = pos_args.get(usize::from(elementpath)) {
                self.record_sink_args(line, CWE_MASK_XPATHI, std::slice::from_ref(q));
                if q.is_tainted_for(CWE_MASK_XPATHI) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-643",
                        rule_id: "otto.verifier.python.xpath-injection",
                        message: "Tainted expression reaches XPath evaluation.",
                    });
                }
            }
            return true;
        }

        // 6. Weak cryptographic hash (CWE-328): hashlib.md5 / hashlib.sha1 / hashlib.new("md5")
        //    (including `from hashlib import md5` and aliased `import hashlib as h`).
        //    Honor `usedforsecurity=False`.
        let non_security_hash = matches!(
            kw_args.get("usedforsecurity"),
            Some(AbstractValue::ConstBool(false))
        ) || kw_raw
            .get("usedforsecurity")
            .is_some_and(|raw| raw.trim() == "False");
        let resolved_hash_func = if obj_txt.is_empty() {
            self.import_bindings
                .get(func_txt)
                .cloned()
                .unwrap_or_else(|| func_txt.to_owned())
        } else {
            let resolved_obj = self.resolve_imported_prefix(obj_txt);
            format!("{resolved_obj}.{mname}")
        };
        if matches!(resolved_hash_func.as_str(), "hashlib.md5" | "hashlib.sha1")
            && !non_security_hash
        {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-328",
                rule_id: "otto.verifier.python.weak-hash",
                message: "Weak cryptographic hash algorithm (MD5/SHA-1) used.",
            });
            return true;
        }
        if resolved_hash_func == "hashlib.new" && !non_security_hash {
            if let Some(AbstractValue::ConstStr(alg)) = pos_args.first() {
                if is_weak_hash_algorithm(alg) {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-328",
                        rule_id: "otto.verifier.python.weak-hash",
                        message: "Weak cryptographic hash algorithm passed to hashlib.new().",
                    });
                }
            }
            return true;
        }

        // 10. Insecure Cookie (CWE-614): response.set_cookie(..., secure=False)
        if mname == "set_cookie" {
            if let Some(AbstractValue::ConstBool(false)) = kw_args.get("secure") {
                self.analysis.detected_sinks.push(SinkObservation {
                    line,
                    cwe: "CWE-614",
                    rule_id: "otto.verifier.python.insecure-cookie",
                    message: "Cookie is explicitly configured with secure=False.",
                });
            }
            self.check_cookie_httponly(line, kw_raw);
            let on = |k: &str| matches!(kw_args.get(k), Some(AbstractValue::ConstBool(true)));
            let flags = if on("secure") && on("httponly") {
                AbstractValue::Clean
            } else {
                AbstractValue::Unknown
            };
            self.record_sink_args(line, super::super::eval::CWE_MASK_COOKIE, &[flags]);
            return true;
        }

        // 11. XXE (CWE-611): lxml.etree.parse / fromstring (stdlib xml.etree disables external
        //     entities by default and is NOT vulnerable to XXE, even if lxml is also imported!).
        let resolved_obj = self.resolve_imported_prefix(obj_txt);
        let is_stdlib_or_defused = resolved_obj.starts_with("xml.")
            || obj_txt.starts_with("xml.")
            || resolved_obj.contains("defused")
            || obj_txt.contains("defused")
            || obj_txt.contains("ElementTree")
            || obj_txt == "ET";
        let is_lxml = !is_stdlib_or_defused
            && (resolved_obj.starts_with("lxml.")
                || resolved_obj == "lxml"
                || (obj_txt == "etree"
                    && self
                        .imports
                        .iter()
                        .any(|i| i.contains("lxml") && i.contains("etree"))));
        if matches!(mname, "parse" | "fromstring") && is_lxml {
            if let Some(xml_arg) = pos_args.first() {
                self.record_sink_args(line, CWE_MASK_XXE, std::slice::from_ref(xml_arg));
                if xml_arg.is_tainted_for(CWE_MASK_XXE) && self.safe_xml_parsers.is_empty() {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-611",
                        rule_id: "otto.verifier.python.xxe",
                        message: "Untrusted XML reaches parser without entity resolution disabled.",
                    });
                }
            }
            return true;
        }
        false
    }

    /// `set_cookie("session", token, httponly=False)`: page scripts can read the login (CWE-1004).
    /// Only when written out, and not for a cookie that is being removed.
    fn check_cookie_httponly(&mut self, line: u64, kw_raw: &HashMap<String, String>) {
        let given = |keys: &[&str]| {
            keys.iter()
                .find_map(|key| kw_raw.get(*key))
                .map_or("", |raw| raw.trim())
        };
        let name = given(&["#0", "key", "name"]);
        let constant = self.constants.get(name).map_or("", String::as_str);
        if given(&["httponly"]) != "False"
            || given(&["max_age"]) == "0"
            || given(&["expires"]) == "0"
            || !is_session_cookie([name, constant], given(&["#1", "value"]))
        {
            return;
        }
        self.analysis.detected_sinks.push(SinkObservation {
            line,
            cwe: "CWE-1004",
            rule_id: HTTPONLY_RULE,
            message: "The session cookie is set with httponly=False, so page scripts can read it.",
        });
    }

    pub(super) fn eval_py_literal_only(&self, node: Node<'a>, depth: u8) -> AbstractValue {
        if depth > 4 {
            return AbstractValue::Unknown;
        }
        match node.kind() {
            "parenthesized_expression" => node
                .named_child(0)
                .map(|c| self.eval_py_literal_only(c, depth + 1))
                .unwrap_or(AbstractValue::Unknown),
            "integer" => self
                .text(node)
                .replace('_', "")
                .parse::<i64>()
                .map(AbstractValue::ConstInt)
                .unwrap_or(AbstractValue::Clean),
            "float" | "none" => AbstractValue::Clean,
            "true" => AbstractValue::ConstBool(true),
            "false" => AbstractValue::ConstBool(false),
            "string" => {
                let raw = self.text(node).trim();
                let unprefixed = raw.trim_start_matches(['r', 'R', 'b', 'B', 'u', 'U']);
                if (unprefixed.starts_with("\"\"\"")
                    && unprefixed.ends_with("\"\"\"")
                    && unprefixed.len() >= 6)
                    || (unprefixed.starts_with("'''")
                        && unprefixed.ends_with("'''")
                        && unprefixed.len() >= 6)
                {
                    AbstractValue::ConstStr(unprefixed[3..unprefixed.len() - 3].to_owned())
                } else if unprefixed.len() >= 2
                    && ((unprefixed.starts_with('"') && unprefixed.ends_with('"'))
                        || (unprefixed.starts_with('\'') && unprefixed.ends_with('\'')))
                {
                    AbstractValue::ConstStr(unprefixed[1..unprefixed.len() - 1].to_owned())
                } else {
                    AbstractValue::Clean
                }
            }
            _ => AbstractValue::Unknown,
        }
    }

    /// Linear O(N) fallback scan over `root` executed ONLY when abstract interpretation
    /// hits `MAX_PY_STEPS` or `MAX_PY_EVAL_DEPTH`.
    ///
    /// Guarantees standalone Python AST detectors (`verify=False`, weak hashes,
    /// `set_cookie(secure=False)`, unconditional framework rules) still fire in giant functions.
    pub(super) fn scan_standalone_sinks_fallback(
        &mut self,
        root: Node<'a>,
        skip_nested_defs: bool,
    ) {
        let mut seen: HashSet<(u64, &'static str)> = self
            .analysis
            .detected_sinks
            .iter()
            .map(|s| (s.line, s.rule_id))
            .collect();

        let mut stack: Vec<Node<'a>> = vec![root];
        let mut visited = 0usize;

        while let Some(node) = stack.pop() {
            visited += 1;
            if visited > MAX_PY_STANDALONE_SCAN_NODES {
                break;
            }
            if skip_nested_defs
                && node.id() != root.id()
                && matches!(node.kind(), "function_definition" | "class_definition")
            {
                continue;
            }
            if node.kind() == "call" {
                if let Some(func_n) = node.child_by_field_name("function") {
                    let func_txt = self.text(func_n);
                    let line = self.line_of(node);
                    let mut pos_args: Vec<AbstractValue> = Vec::new();
                    let mut kw_args: HashMap<String, AbstractValue> = HashMap::new();
                    let mut kw_raw: HashMap<String, String> = HashMap::new();
                    if let Some(arg_list) = node.child_by_field_name("arguments") {
                        let mut c = arg_list.walk();
                        for ch in arg_list.named_children(&mut c) {
                            if ch.kind() == "keyword_argument" {
                                if let (Some(kn), Some(vn)) = (
                                    ch.child_by_field_name("name"),
                                    ch.child_by_field_name("value"),
                                ) {
                                    let k = self.text(kn).to_owned();
                                    kw_raw.insert(k.clone(), self.text(vn).to_owned());
                                    kw_args.insert(k, self.eval_py_literal_only(vn, 0));
                                }
                            } else {
                                let idx = pos_args.len();
                                if idx == 0 {
                                    kw_raw.insert("#0".to_owned(), self.text(ch).to_owned());
                                } else if idx == 1 {
                                    kw_raw.insert("#1".to_owned(), self.text(ch).to_owned());
                                }
                                pos_args.push(self.eval_py_literal_only(ch, 0));
                            }
                        }
                    }
                    let (obj_txt, mname) = if func_n.kind() == "attribute" {
                        (
                            func_n
                                .child_by_field_name("object")
                                .map(|n| self.text(n))
                                .unwrap_or(""),
                            func_n
                                .child_by_field_name("attribute")
                                .map(|n| self.text(n))
                                .unwrap_or(""),
                        )
                    } else {
                        ("", func_txt)
                    };

                    let before = self.analysis.detected_sinks.len();
                    self.check_py_tls_bypass(line, func_txt, obj_txt, mname, &kw_args, &kw_raw);

                    // Weak cryptographic hash (CWE-328), honoring `usedforsecurity=False`.
                    let non_security_hash = matches!(
                        kw_args.get("usedforsecurity"),
                        Some(AbstractValue::ConstBool(false))
                    ) || kw_raw
                        .get("usedforsecurity")
                        .is_some_and(|raw| raw.trim() == "False");
                    let resolved_hash_func = if obj_txt.is_empty() {
                        self.import_bindings
                            .get(func_txt)
                            .cloned()
                            .unwrap_or_else(|| func_txt.to_owned())
                    } else {
                        format!("{}.{mname}", self.resolve_imported_prefix(obj_txt))
                    };
                    if matches!(resolved_hash_func.as_str(), "hashlib.md5" | "hashlib.sha1")
                        && !non_security_hash
                    {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-328",
                            rule_id: "otto.verifier.python.weak-hash",
                            message: "Weak cryptographic hash algorithm (MD5/SHA-1) used.",
                        });
                    } else if resolved_hash_func == "hashlib.new" && !non_security_hash {
                        if let Some(AbstractValue::ConstStr(alg)) = pos_args.first() {
                            if is_weak_hash_algorithm(alg) {
                                self.analysis.detected_sinks.push(SinkObservation {
                                    line,
                                    cwe: "CWE-328",
                                    rule_id: "otto.verifier.python.weak-hash",
                                    message:
                                        "Weak cryptographic hash algorithm passed to hashlib.new().",
                                });
                            }
                        }
                    }

                    // Insecure Cookie (CWE-614): `set_cookie(..., secure=False)`
                    if mname == "set_cookie"
                        && matches!(kw_args.get("secure"), Some(AbstractValue::ConstBool(false)))
                    {
                        self.analysis.detected_sinks.push(SinkObservation {
                            line,
                            cwe: "CWE-614",
                            rule_id: "otto.verifier.python.insecure-cookie",
                            message: "Cookie is explicitly configured with secure=False.",
                        });
                    }
                    if mname == "set_cookie" {
                        self.check_cookie_httponly(line, &kw_raw);
                    }

                    // Unconditional framework rules (JWT alg=none, ReDoS, etc.).
                    if let Some(hit) = super::super::frameworks::python::match_py_framework_sink(
                        func_txt,
                        obj_txt,
                        mname,
                        &pos_args,
                        &kw_args,
                        &kw_raw,
                        &self.imports,
                    ) {
                        if hit.scope == super::super::frameworks::SinkArgScope::Unconditional {
                            self.analysis.detected_sinks.push(SinkObservation {
                                line,
                                cwe: hit.cwe,
                                rule_id: hit.rule_id,
                                message: hit.message,
                            });
                        }
                    }

                    // Deduplicate any newly added sinks against already-seen (line, rule_id).
                    if self.analysis.detected_sinks.len() > before {
                        let tail = self.analysis.detected_sinks.split_off(before);
                        for obs in tail {
                            if seen.insert((obs.line, obs.rule_id)) {
                                self.analysis.detected_sinks.push(obs);
                            }
                        }
                    }
                }
            }

            let mut c = node.walk();
            for ch in node.named_children(&mut c) {
                stack.push(ch);
            }
        }
    }

    pub(super) fn widen_aliased_containers(&mut self, names: &[String], env: &mut Env) {
        if names.is_empty() {
            return;
        }
        for name in names {
            self.fixed_host_url_vars.remove(name);
            self.safe_argv_list_vars.remove(name);
            widen_var(env, name, &AbstractValue::Unknown);
        }
        self.analysis.incomplete = true;
    }

    /// Resolves the leading identifier of a dotted prefix through `self.import_bindings`
    /// (e.g. `import xml.etree.ElementTree as ET` -> `"ET"` becomes `"xml.etree.ElementTree"`).
    pub(super) fn resolve_imported_prefix(&self, prefix: &str) -> String {
        if prefix.is_empty() {
            return String::new();
        }
        if let Some(exact) = self.import_bindings.get(prefix) {
            return exact.clone();
        }
        if let Some((head, tail)) = prefix.split_once('.') {
            if let Some(bound) = self.import_bindings.get(head) {
                return format!("{bound}.{tail}");
            }
        }
        prefix.to_owned()
    }

    /// Resolves a sanitizer call against `file_defined_fns`, `import_bindings`, and the framework
    /// catalog: same-file definitions and unimported bare names (or `from re import escape`) are
    /// never credited as sanitizers.
    pub(super) fn resolve_py_sanitizer_mask(
        &self,
        func_txt: &str,
        obj_txt: &str,
        mname: &str,
    ) -> Option<u32> {
        if obj_txt.is_empty() {
            if self.file_defined_fns.contains(func_txt) {
                return None;
            }
            if let Some(resolved) = self.import_bindings.get(func_txt) {
                let res_mname = resolved.rsplit('.').next().unwrap_or(mname);
                return super::super::frameworks::python::py_framework_sanitizer_mask(
                    resolved,
                    res_mname,
                    &self.imports,
                );
            }
            return super::super::frameworks::python::py_framework_sanitizer_mask(
                func_txt,
                mname,
                &self.imports,
            );
        }
        if matches!(obj_txt, "self" | "cls") && self.file_defined_fns.contains(mname) {
            return None;
        }
        let resolved_obj = self.resolve_imported_prefix(obj_txt);
        let resolved_func = format!("{resolved_obj}.{mname}");
        super::super::frameworks::python::py_framework_sanitizer_mask(
            &resolved_func,
            mname,
            &self.imports,
        )
    }

    pub(super) fn apply_guard_refinements(&mut self, cond: Node<'a>, holds: bool, env: &mut Env) {
        self.refine_guard(cond, holds, env, 0);
    }
}
