use super::*;

fn analyze(src: &str, method: &str) -> (MethodAnalysis, Option<AbstractValue>, Option<String>) {
    let tree = parse_java(src).expect("valid java");
    let proj = ProjectIndex::new(HashMap::new(), HashMap::new());
    let mut stack = vec![tree.root_node()];
    let mut target = None;
    while let Some(cur) = stack.pop() {
        if cur.kind() == "method_declaration"
            && cur
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(src.as_bytes()).ok())
                == Some(method)
        {
            target = Some(cur);
            break;
        }
        let mut c = cur.walk();
        for ch in cur.named_children(&mut c) {
            stack.push(ch);
        }
    }
    let mnode = target.expect("method not found");
    MethodEvaluator::new(src, &tree, &proj, 0).analyze_method(mnode, Env::default())
}

fn all_sink_args_safe(analysis: &MethodAnalysis, mask: u32) -> bool {
    let mut saw = false;
    for ((_, m), args) in &analysis.line_sink_args {
        if *m == mask {
            saw = true;
            if !args.iter().all(|v| v.is_provably_safe_for(mask)) {
                return false;
            }
        }
    }
    saw
}

fn hits(body: &str, cwe: &str) -> Vec<u64> {
    let src = format!("class A {{\nvoid h(HttpServletRequest req, HttpServletResponse res) throws Exception {{\nString t = req.getParameter(\"t\");\n{body}\n}}\n}}\n");
    let mut lines: Vec<u64> = analyze(&src, "h")
        .0
        .detected_sinks
        .iter()
        .filter(|s| s.cwe == cwe)
        .map(|s| s.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

#[test]
fn a_fixed_host_or_checked_host_is_not_ssrf_or_redirect() {
    let fixed = "String a = \"https://api.example.com/u/\" + t;\nnew URL(a).openStream();\nStringBuilder b = new StringBuilder(\"https://api.example.com/\");\nb.append(t);\nnew URL(b.toString()).openStream();\nnew URL(String.format(\"https://api.example.com/%s\", t)).openStream();\nnew URL(String.format(\"https://%s/x\", t)).openStream();\nnew URL(\"https://api.example.com\" + t).openStream();\nres.sendRedirect(\"/home?next=\" + t);\nres.sendRedirect(\"/\" + t);";
    assert_eq!(hits(fixed, "CWE-918"), [10, 11]);
    assert_eq!(hits(fixed, "CWE-601"), [13]);
    let guards = "URI u = new URI(t);\nString host = u.getHost();\nif (\"a.com\".equalsIgnoreCase(host)) {\nnew URL(t).openStream();\n}\nif (t.matches(\"[a-zA-Z0-9_-]+\")) {\nnew URL(t).openStream();\n}\nif (t.contains(\"a.com\")) {\nnew URL(t).openStream();\n}\nif (!\"a.com\".equals(u.getHost())) {\nreturn;\n}\nnew URL(t).openStream();";
    assert_eq!(hits(guards, "CWE-918"), [13]);
}

#[test]
fn plain_text_responses_and_hardened_xml_readers_are_safe() {
    let body = "res.getWriter().print(t);\nif (t.length() > 3) {\nres.setContentType(\"text/plain\");\nres.getWriter().print(t);\nreturn;\n}\nres.getWriter().print(t);\nres.addHeader(\"Content-Type\", \"application/json\");\nres.getWriter().print(t);\nres.setContentType(\"text/html\");\nres.getWriter().print(t);";
    assert_eq!(hits(body, "CWE-79"), [4, 10, 14]);
    let xml = "SAXReader a = new SAXReader();\na.read(t);\nSAXReader b = new SAXReader();\nb.setFeature(\"http://apache.org/xml/features/disallow-doctype-decl\", true);\nb.read(t);\nSAXReader c = new SAXReader();\nc.setFeature(\"http://apache.org/xml/features/disallow-doctype-decl\", false);\nc.setFeature(\"http://xml.org/sax/features/external-general-entities\", false);\nc.setFeature(\"http://xml.org/sax/features/external-parameter-entities\", false);\nc.read(t);";
    assert_eq!(hits(xml, "CWE-611"), [5, 13]);
}

#[test]
fn hardened_factories_typed_json_and_compiled_patterns_are_safe() {
    let xml = "DocumentBuilderFactory f = SecureDocumentBuilderFactory.newInstance();\nDocumentBuilder b = f.newDocumentBuilder();\nb.parse(t);\nDocumentBuilderFactory g = DocumentBuilderFactory.newInstance();\nDocumentBuilder c = g.newDocumentBuilder();\nc.parse(t);";
    assert_eq!(hits(xml, "CWE-611"), [9]);
    let json = "JSONDeserializer<User> d = new JSONDeserializer<>();\nd.deserialize(t);\nd.deserialize(t, User.class);\nd.deserialize(t, Object.class);\nd.deserializeInto(t, new User());";
    assert_eq!(hits(json, "CWE-502"), [5, 7]);
    let pattern = "Pattern p = Pattern.compile(\"[a-z]+\");\nRuntime.getRuntime().exec(t);\nif (p.matcher(t).matches()) {\nRuntime.getRuntime().exec(t);\n}";
    assert_eq!(hits(pattern, "CWE-78"), [5]);
}

#[test]
fn values_without_parent_steps_below_a_folder_are_safe() {
    let src = "if (t.contains(\"..\")) {\nreturn;\n}\nnew FileInputStream(\"/srv/\" + t);\nnew FileInputStream(t);";
    assert_eq!(hits(src, "CWE-22"), [8]);
    let resolved = "if (t.contains(\"..\")) {\nreturn;\n}\nPath b = Paths.get(\"/srv\");\nnew FileInputStream(b.resolve(t).toFile());";
    assert_eq!(hits(resolved, "CWE-22"), [8]);
}

#[test]
fn file_names_without_separators_and_checked_prefixes_are_safe() {
    let name = "if (t.contains(\"..\") || t.contains(\"/\")) {\nreturn;\n}\nnew FileReader(t);";
    assert_eq!(hits(name, "CWE-22"), [] as [u64; 0]);
    let only_dots = "if (t.contains(\"..\")) {\nreturn;\n}\nnew FileReader(t);";
    assert_eq!(hits(only_dots, "CWE-22").len(), 1);
    let only_slash = "if (t.contains(\"/\")) {\nreturn;\n}\nnew FileReader(t + \"/x\");";
    assert_eq!(hits(only_slash, "CWE-22").len(), 1);
    let base = "File f = new File(t);\nString b = f.getName();\nif (!b.contains(\"..\")) {\nnew FileReader(b);\n}";
    assert_eq!(hits(base, "CWE-22"), [] as [u64; 0]);
    let prefix =
        |cond: &str| hits(&format!("if ({cond}) {{\nnew FileReader(t);\n}}"), "CWE-22").len();
    assert_eq!(
        prefix("!t.contains(\"..\") && t.startsWith(\"/srv/pub/\")"),
        0
    );
    assert_eq!(
        prefix("t.startsWith(\"/srv/pub/\") && !t.contains(\"..\")"),
        0
    );
    assert_eq!(
        prefix("!t.contains(\"..\") && t.startsWith(home + \"/\")"),
        0
    );
    assert_eq!(
        prefix("!t.contains(\"..\") && t.startsWith(\"/srv/pub\")"),
        1
    );
    assert_eq!(prefix("t.startsWith(\"/srv/pub/\")"), 1);
}

#[test]
fn fixed_programs_and_host_sets_are_safe() {
    let cmd = "new ProcessBuilder(\"convert\", t).start();\nnew ProcessBuilder(\"sh\", \"-c\", t).start();\nnew ProcessBuilder(t).start();\nList<String> a = new ArrayList<>();\na.add(\"convert\");\na.add(t);\nnew ProcessBuilder(a).start();\nList<String> b = new ArrayList<>();\nb.add(\"bash\");\nb.add(t);\nnew ProcessBuilder(b).start();\nnew ProcessBuilder(\"/usr/bin/env\", \"cp\", t).start();\nnew ProcessBuilder(\"/usr/bin/env\", t).start();";
    assert_eq!(hits(cmd, "CWE-78"), [5, 6, 14, 16]);
    let url = "URI u = new URI(t);\nString h = u.getHost();\nif (Set.of(\"a.com\", \"b.com\").contains(h)) {\nres.sendRedirect(u.toString());\n}\nif (Set.of(\"a.com\", t).contains(h)) {\nres.sendRedirect(u.toString());\n}\nif (t.startsWith(\"https://a.com/\")) {\nres.sendRedirect(t);\n}\nif (t.startsWith(\"https://a.com\")) {\nres.sendRedirect(t);\n}";
    assert_eq!(hits(url, "CWE-601"), [10, 16]);
    let ldap = "LdapTemplate c = tpl();\nc.find(LdapQueryBuilder.query().filter(\"(uid={0})\", t), null);\nc.find(LdapQueryBuilder.query().filter(\"(uid=\" + t + \")\"), null);\nc.search(LdapNameBuilder.newInstance().add(\"ou\", t).build(), \"x\");\nc.search(\"ou=x\", \"(uid=\" + Filter.encodeValue(t) + \")\");";
    assert_eq!(hits(ldap, "CWE-90"), [6]);
}

#[test]
fn eval_binary_handles_strict_equality_operators() {
    assert_eq!(
        eval_binary(
            "===",
            &AbstractValue::ConstInt(0),
            &AbstractValue::ConstInt(0)
        ),
        AbstractValue::ConstBool(true)
    );
    assert_eq!(
        eval_binary(
            "!==",
            &AbstractValue::ConstInt(2),
            &AbstractValue::ConstInt(2)
        ),
        AbstractValue::ConstBool(false)
    );
    assert_eq!(
        eval_binary(
            "===",
            &AbstractValue::ConstBool(false),
            &AbstractValue::ConstBool(false)
        ),
        AbstractValue::ConstBool(true)
    );
}

#[test]
fn anonymous_class_body_marks_incomplete_and_widens_captured_list() {
    let src = r#"
    class T {
        void f(Map<String, String[]> m, Statement st) throws Exception {
            List<String> l = new ArrayList<>();
            m.forEach(new BiConsumer<String, String[]>() {
                public void accept(String k, String[] v) { l.add(v[0]); }
            });
            if (!l.isEmpty()) {
                st.executeQuery("SELECT " + l.get(0));
            }
        }
    }
"#;
    let (a, _, _) = analyze(src, "f");
    assert!(a.incomplete);
    assert!(a.pruned_ranges.is_empty());
    assert!(!all_sink_args_safe(&a, CWE_MASK_SQLI));
}

#[test]
fn escaped_builder_in_list_add_field_store_and_clean_array() {
    let src = r#"
    class T {
        Object buf;
        void listEscape(HttpServletRequest req, Statement st) throws Exception {
            StringBuilder sb = new StringBuilder("safe");
            List<Object> parts = new ArrayList<>();
            parts.add(sb);
            fill(parts, req);
            st.executeQuery(sb.toString());
        }
        void fieldEscape(Statement st) throws Exception {
            StringBuilder sb = new StringBuilder("safe");
            this.buf = sb;
            mutate();
            st.executeQuery(sb.toString());
        }
        void arrayEscape(HttpServletRequest req, Statement st) throws Exception {
            String[] parts = "a,b".split(",");
            fill(parts, req);
            st.executeQuery(parts[0]);
        }
    }
"#;
    for m in ["listEscape", "fieldEscape", "arrayEscape"] {
        let (a, _, _) = analyze(src, m);
        assert!(!all_sink_args_safe(&a, CWE_MASK_SQLI), "{m}");
    }
}

#[test]
fn stale_concrete_class_cleared_and_return_classes_joined() {
    let src = r#"
    class Base { String sql() { return "SELECT 1"; } }
    class ConstImpl extends Base { String sql() { return "SELECT 1"; } }
    class ImplA extends Base {}
    class ImplB extends Base {}
    class T {
        void f(HttpServletRequest req, Statement st, Registry reg) throws Exception {
            Base b = new ConstImpl();
            b = reg.lookup(req.getParameter("t"));
            st.executeQuery(b.sql());
        }
        Base pickDiff(boolean c) {
            if (c) { return new ImplA(); }
            return new ImplB();
        }
        Base pickSame(boolean c) {
            if (c) { return new ImplA(); }
            return new ImplA();
        }
    }
"#;
    let (a, _, _) = analyze(src, "f");
    assert!(!all_sink_args_safe(&a, CWE_MASK_SQLI));
    let (_, _, diff_cls) = analyze(src, "pickDiff");
    assert_eq!(diff_cls, None);
    let (_, _, same_cls) = analyze(src, "pickSame");
    assert_eq!(same_cls.as_deref(), Some("ImplA"));
}

#[test]
fn compound_plus_eq_clears_normalized_and_path_starts_with_requires_const_dir() {
    let src = r#"
    class T {
        void plusEq(HttpServletRequest req, File b) throws Exception {
            String p = new File(b, "x").getCanonicalPath();
            p += "/" + req.getParameter("f");
            if (!p.startsWith("/srv/data/")) return;
            new FileInputStream(p);
        }
        void taintedRoot(HttpServletRequest req) throws Exception {
            Path root = Paths.get(req.getParameter("r"));
            Path p = root.resolve("a").normalize();
            if (!p.startsWith(root)) return;
            Files.readAllBytes(p);
        }
        void slashRoot(String name) throws Exception {
            Path root = Paths.get("/");
            Path p = root.resolve(name).normalize();
            if (!p.startsWith(root)) return;
            Files.readAllBytes(p);
        }
        void unknownRoot(Path root, String name) throws Exception {
            Path p = root.resolve(name).normalize();
            if (!p.startsWith(root)) return;
            Files.readAllBytes(p);
        }
        void safeConstRoot(String name) throws Exception {
            Path root = Paths.get("/srv/data");
            Path p = root.resolve(name).normalize();
            if (!p.startsWith(root)) return;
            Files.readAllBytes(p);
        }
    }
"#;
    let last_path_sink_safe = |a: &MethodAnalysis| {
        let max_line = a
            .line_sink_args
            .keys()
            .filter(|(_, m)| *m == CWE_MASK_PATH)
            .map(|(l, _)| *l)
            .max()
            .expect("expected PATH sink");
        a.line_sink_args
            .get(&(max_line, CWE_MASK_PATH))
            .is_some_and(|args| {
                !args.is_empty() && args.iter().all(|v| v.is_provably_safe_for(CWE_MASK_PATH))
            })
    };
    for m in ["plusEq", "taintedRoot", "slashRoot", "unknownRoot"] {
        let (a, _, _) = analyze(src, m);
        assert!(!last_path_sink_safe(&a), "{m}");
    }
    let (safe_a, _, _) = analyze(src, "safeConstRoot");
    assert!(last_path_sink_safe(&safe_a));
}

#[test]
fn short_circuit_ternary_labeled_break_and_patterns_are_sound() {
    let src = r#"
    class T {
        void shortCircuitOr(HttpServletRequest req, Statement st, boolean c) throws Exception {
            String v = req.getParameter("q");
            if (c || (v = "ok") != null) {}
            st.executeQuery("SELECT " + v);
        }
        void ternaryAssign(HttpServletRequest req, Statement st, boolean c) throws Exception {
            String v = req.getParameter("q");
            String x = c ? (v = "ok") : "no";
            st.executeQuery("SELECT " + v);
        }
        void labeledBreak(HttpServletRequest req, Statement st, boolean c) throws Exception {
            String v = "init";
            out: { if (c) { v = req.getParameter("q"); break out; } v = "ok"; }
            st.executeQuery("SELECT " + v);
        }
        void catchParamShadow(Statement st) throws Exception {
            String e = "safe";
            try {
                risky();
            } catch (Exception e) {
                st.executeQuery(e.toString());
            }
        }
        void instanceofPattern(Object o, Statement st) throws Exception {
            String s = "safe";
            if (o instanceof String s) {
                st.executeQuery(s);
            }
        }
    }
"#;
    for m in [
        "shortCircuitOr",
        "ternaryAssign",
        "catchParamShadow",
        "instanceofPattern",
    ] {
        let (a, _, _) = analyze(src, m);
        assert!(!all_sink_args_safe(&a, CWE_MASK_SQLI), "{m}");
    }
    let (lb, _, _) = analyze(src, "labeledBreak");
    assert!(lb.incomplete);
    let (inst, _, _) = analyze(src, "instanceofPattern");
    assert!(inst.incomplete);
}

#[test]
fn field_access_length_and_int32_wrapping() {
    let src = r#"
    class T {
        void customLengthField(Foo f, Statement st) throws Exception {
            st.executeQuery(f.length);
        }
        void fieldObjSideEffect(HttpServletRequest req, Statement st) throws Exception {
            String v = "safe";
            Object x = (v = req.getParameter("q")).field;
            st.executeQuery(v);
        }
        int wrapInc() {
            int x = 2147483647;
            x++;
            return x;
        }
        int wrapNeg() {
            int y = -2147483648;
            return -y;
        }
    }
"#;
    let (len_a, _, _) = analyze(src, "customLengthField");
    assert!(!all_sink_args_safe(&len_a, CWE_MASK_SQLI));
    let (se_a, _, _) = analyze(src, "fieldObjSideEffect");
    assert!(!all_sink_args_safe(&se_a, CWE_MASK_SQLI));
    let (_, inc_ret, _) = analyze(src, "wrapInc");
    assert_eq!(inc_ret, Some(AbstractValue::ConstInt(i64::from(i32::MIN))));
    let (_, neg_ret, _) = analyze(src, "wrapNeg");
    assert_eq!(neg_ret, Some(AbstractValue::ConstInt(i64::from(i32::MIN))));
}

#[test]
fn imports_resolution_nested_fields_and_shadowed_sanitizers() {
    let target = "package com.shop.report;\npublic class QueryText {}\n";
    // Same package resolves.
    assert!(!imports_conflict_with_class(
        "package com.shop.report;\nclass C {}\n",
        "QueryText",
        None,
        target
    ));
    // Different package with no import or wildcard import conflicts.
    assert!(imports_conflict_with_class(
        "package com.shop.vendor;\nclass C {}\n",
        "QueryText",
        None,
        target
    ));
    assert!(imports_conflict_with_class(
        "package com.shop.vendor;\nimport com.shop.report.*;\nclass C {}\n",
        "QueryText",
        None,
        target
    ));
    // Explicit single-type import matching target resolves.
    assert!(!imports_conflict_with_class(
        "package com.shop.vendor;\nimport com.shop.report.QueryText;\nclass C {}\n",
        "QueryText",
        None,
        target
    ));
    // Explicit fully-qualified receiver from a different package conflicts.
    assert!(imports_conflict_with_class(
        "package com.shop.report;\nclass C {}\n",
        "QueryText",
        Some("com.other"),
        target
    ));

    // Nested class `final` field must NOT bind into enclosing class's env.
    let nested_src = r#"
    class Outer {
        static class Inner {
            final String secret = "safe";
        }
        void run() {}
    }
"#;
    let tree = parse_java(nested_src).unwrap();
    let outer = find_class_in_tree(tree.root_node(), nested_src, "Outer").unwrap();
    assert!(find_class_in_tree(tree.root_node(), nested_src, "String").is_none());
    let spaced = "class\n  Spaced {}";
    let spaced_tree = parse_java(spaced).unwrap();
    assert!(find_class_in_tree(spaced_tree.root_node(), spaced, "Spaced").is_some());
    let odd = "class /* a */ A {} class // b\n B { int[] of /* c */ (int n) { return of(n); } }";
    let odd_tree = parse_java(odd).unwrap();
    assert!(find_class_in_tree(odd_tree.root_node(), odd, "A").is_some());
    assert!(find_class_in_tree(odd_tree.root_node(), odd, "B").is_some());
    assert!(find_method_in_tree(odd_tree.root_node(), odd, "of", 1).is_some());
    let body = outer.child_by_field_name("body").unwrap();
    let mut env = Env::default();
    bind_class_fields(body, nested_src, false, &mut env);
    assert!(!env.vars.contains_key("secret"));

    // Same-file `HtmlUtils` class and loose suffixes must NOT sanitize XSS.
    let shadowed = r#"
    class HtmlUtils { static String htmlEscape(String s) { return s; } }
    class C {
        void f(HttpServletRequest req, HttpServletResponse resp) throws Exception {
            resp.getWriter().print(HtmlUtils.htmlEscape(req.getParameter("q")));
        }
    }
"#;
    let (sh_a, _, _) = analyze(shadowed, "f");
    assert!(!all_sink_args_safe(&sh_a, CWE_MASK_XSS));
    assert_eq!(standard_sanitizer_mask("myHtmlUtils", "htmlEscape"), None);
    assert_eq!(
        standard_sanitizer_mask("ESAPI.encoder()", "encodeForDN"),
        None
    );
    assert_eq!(
        standard_sanitizer_mask("ESAPI.encoder()", "encodeForSQL"),
        None
    );
}

#[test]
fn spring_ldap_safe_builder_and_fixed_host_ssrf_in_eval() {
    let src = r#"
    import org.springframework.ldap.core.LdapTemplate;
    import org.springframework.ldap.filter.EqualsFilter;
    import org.springframework.web.client.RestTemplate;
    class C {
        void safeLdap(HttpServletRequest req, LdapTemplate ldap) {
            String f = new EqualsFilter("uid", req.getParameter("u")).encode();
            ldap.search("ou=users", f, attrs -> attrs);
        }
        void fixedHostSsrf(HttpServletRequest req, RestTemplate rest) {
            rest.getForObject("https://api.x/users/" + req.getParameter("id"), String.class);
        }
        void dynamicHostSsrf(HttpServletRequest req, RestTemplate rest) {
            String h = req.getParameter("h");
            rest.getForObject("http://{h}/x", String.class, h);
        }
    }
"#;
    let (ldap_a, _, _) = analyze(src, "safeLdap");
    assert!(
        !ldap_a.detected_sinks.iter().any(|s| s.cwe == "CWE-90"),
        "EqualsFilter.encode() must not trigger CWE-90 FP"
    );
    let (fixed_a, _, _) = analyze(src, "fixedHostSsrf");
    assert!(
        !fixed_a.detected_sinks.iter().any(|s| s.cwe == "CWE-918"),
        "Fixed-host prefix must not trigger CWE-918 FP"
    );
    let (dyn_a, _, _) = analyze(src, "dynamicHostSsrf");
    assert!(
        dyn_a.detected_sinks.iter().any(|s| s.cwe == "CWE-918"),
        "Dynamic host template must trigger CWE-918"
    );
}
