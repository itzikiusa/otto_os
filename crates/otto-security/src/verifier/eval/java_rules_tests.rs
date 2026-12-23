//! Java flow rules, each with a safe case and its unsafe twin.
//!
//! Markers at the end of a source line: `//+918` Otto reports CWE-918 there, `//-918` it does
//! not, `//=89` an Opengrep CWE-89 finding there is refuted, `//?89` it is kept.

use super::*;
use crate::verifier::{all_sink_args_on_line_safe, analyze_java_source, build_project_index};

pub(super) fn check_in(source: &str, project: &ProjectIndex) {
    let methods = analyze_java_source(source, project, None).expect("valid java");
    let mut problems = Vec::new();
    for (i, text) in source.lines().enumerate() {
        let line = i as u64 + 1;
        let Some((_, marks)) = text.rsplit_once("//") else {
            continue;
        };
        for mark in marks.split_whitespace() {
            let (kind, cwe) = mark.split_at(1);
            if !cwe.starts_with(|c: char| c.is_ascii_digit()) {
                continue;
            }
            let cwe = format!("CWE-{cwe}");
            let reported = methods.iter().any(|(_, a)| {
                a.detected_sinks
                    .iter()
                    .any(|s| s.line == line && s.cwe == cwe)
            });
            let refuted = methods.iter().any(|(_, a)| {
                !a.incomplete && all_sink_args_on_line_safe(a, line, cwe_to_mask(&cwe))
            });
            let ok = match kind {
                "+" => reported,
                "-" => !reported,
                "=" => !reported && refuted,
                "?" => !refuted,
                _ => continue,
            };
            if !ok {
                problems.push(format!("{line}: {} (want {mark})", text.trim()));
            }
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}

pub(super) fn check(source: &str) {
    check_in(source, &ProjectIndex::new(HashMap::new(), HashMap::new()));
}

/// Wraps statements in a servlet method where `t` is request input and `host` is not.
pub(super) fn check_body(body: &str) {
    check(&format!(
        "class A {{\nvoid h(HttpServletRequest req, HttpServletResponse res, String host, int id, boolean on) throws Exception {{\nString t = req.getParameter(\"t\");\n{body}\n}}\n}}\n"
    ));
}

#[test]
fn text_after_a_fixed_host_cannot_change_it() {
    check_body(
        r#"
        new URL(String.format("http://%s", "myserver.com") + "/" + t).openStream(); //-918
        new URL(String.format("http://%s", t) + "/").openStream(); //+918
        new URL("https://a.com" + ("/" + t)).openStream(); //-918
        new URL(host + ("/" + t)).openStream(); //-918
        new URL("/api" + ("/" + t)).openStream(); //-918
        new URL("http:" + ("/" + t)).openStream(); //+918
        new URL("http:/" + ("/" + t)).openStream(); //+918
        new URL("" + ("/" + t)).openStream(); //+918
        new URL(host + ":/" + ("/" + t)).openStream(); //+918
        String p = host;
        p += "/" + t;
        new URL(p).openStream(); //-918
        String q = "http:";
        q += "/" + t;
        new URL(q).openStream(); //+918
        new URL(new StringBuilder(host).append("/" + t).toString()).openStream(); //-918
        StringBuilder s = new StringBuilder(16);
        s.append("/").append(t);
        new URL(s.toString()).openStream(); //+918
        "#,
    );
}

#[test]
fn a_fixed_dispatcher_path_with_a_query_is_safe() {
    check_body(
        r#"
        StringBuilder u = new StringBuilder(200);
        u.append("/UI/Login");
        u.append('?').append(t);
        String f = u.toString();
        req.getRequestDispatcher(f).forward(req, res); //-22
        req.getRequestDispatcher("/UI/" + t).forward(req, res); //+22
        new FileInputStream("/srv/a?" + t); //+22
        "#,
    );
}

#[test]
fn local_methods_and_unused_views_are_not_redirects() {
    check(
        r#"
class A {
  String redirect(String path) { return "x:" + path; }
  void a(HttpServletRequest req) {
    String v = redirect(req.getParameter("n")); //-601
    new ModelAndView(new RedirectView(req.getParameter("n"))); //-601
  }
  ModelAndView b(HttpServletRequest req) {
    return new ModelAndView("home", "view", new RedirectView(req.getParameter("n"))); //-601
  }
  ModelAndView c(HttpServletRequest req) {
    return new ModelAndView(new RedirectView(req.getParameter("n"))); //+601
  }
}
"#,
    );
    check(
        r#"
class B extends Controller {
  Result a(HttpServletRequest req) {
    return redirect(req.getParameter("n")); //+601
  }
}
"#,
    );
}

#[test]
fn a_helper_that_throws_on_bad_input_checks_its_argument() {
    check(
        r#"
class A {
  private void validate(String s) {
    if (!s.matches("[a-zA-Z0-9_-]+")) { throw new IllegalArgumentException("bad"); }
  }
  private void onlyLogs(String s) {
    if (!s.matches("[a-zA-Z0-9_-]+")) { log(s); }
  }
  private void trims(String s) {
    s = s.trim();
    if (!s.matches("[a-zA-Z0-9_-]+")) { throw new IllegalArgumentException("bad"); }
  }
  private void mayReturn(String s, boolean ok) {
    if (ok) { return; }
    if (!s.matches("[a-zA-Z0-9_-]+")) { throw new IllegalArgumentException("bad"); }
  }
  static void letters(String s) {
    for (int i = 0; i < s.length(); i++) {
      char c = s.charAt(i);
      if (!Character.isLetter(c)) { throw new RuntimeException("bad " + s); }
    }
  }
  static void someLetters(String s) {
    for (int i = 1; i < s.length(); i++) {
      char c = s.charAt(i);
      if (!Character.isLetter(c)) { throw new RuntimeException("bad " + s); }
    }
  }
  void a(HttpServletRequest req) throws Exception {
    String t = req.getParameter("t");
    validate(t);
    new URL(t).openStream(); //-918
  }
  void b(HttpServletRequest req) throws Exception {
    String t = req.getParameter("t");
    onlyLogs(t);
    new URL(t).openStream(); //+918
  }
  void c(HttpServletRequest req) throws Exception {
    String t = req.getParameter("t");
    trims(t);
    new URL(t).openStream(); //+918
  }
  void d(HttpServletRequest req, boolean ok) throws Exception {
    String t = req.getParameter("t");
    mayReturn(t, ok);
    new URL(t).openStream(); //+918
  }
  void e(HttpServletRequest req, Statement st) throws Exception {
    String t = req.getParameter("t");
    letters(t);
    st.executeQuery("select " + t); //=89
  }
  void f(HttpServletRequest req, Statement st) throws Exception {
    String t = req.getParameter("t");
    someLetters(t);
    st.executeQuery("select " + t); //+89
  }
}
"#,
    );
}

#[test]
fn matcher_variables_check_the_text_they_match() {
    check_body(
        r#"
        Pattern p = Pattern.compile("([a-zA-Z0-9_-]+)");
        Matcher m = p.matcher(t);
        new URL(t).openStream(); //+918
        if (m.matches()) {
        new URL(t).openStream(); //-918
        new URL(m.group(1)).openStream(); //-918
        }
        if (m.find()) {
        new URL(t).openStream(); //+918
        }
        Pattern any = Pattern.compile("(.+)");
        Matcher n = any.matcher(t);
        if (n.matches()) {
        new URL(t).openStream(); //+918
        new URL(n.group(1)).openStream(); //+918
        }
        "#,
    );
}

#[test]
fn a_host_list_with_null_needs_a_null_check() {
    check_body(
        r#"
        URI u = new URI(t);
        String h = u.getHost();
        if (h != null && Arrays.asList("a.com", null).contains(h)) {
        res.sendRedirect(u.toString()); //-601
        }
        if (Arrays.asList("a.com", null).contains(h)) {
        res.sendRedirect(u.toString()); //+601
        }
        "#,
    );
}

#[test]
fn lists_and_arrays_keep_their_fixed_program() {
    check(
        r#"
class A {
  private static final String TOOL = "/bin/cp";
  static String getTool() { return "/bin/cp"; }
  static String[] build(String arg) { return new String[]{"/usr/bin/env", "/bin/cp", arg}; }
  static String[] raw(String arg) { return new String[]{"/usr/bin/env", arg}; }
  static void a(String arg, boolean on) throws IOException {
    new ProcessBuilder(new String[]{"/usr/bin/env", getTool(), arg}).start(); //=78
    new ProcessBuilder(new String[]{"/usr/bin/env", TOOL, arg}).start(); //=78
    new ProcessBuilder(build(arg)).start(); //=78
    new ProcessBuilder(raw(arg)).start(); //?78
    String[] f = new String[]{"/usr/bin/env", "/bin/cp", "x", "/tmp"};
    f[2] = arg;
    new ProcessBuilder(f).start(); //=78
    String[] c = Arrays.copyOf(f, 4);
    c[2] = arg;
    new ProcessBuilder(c).start(); //=78
    c[1] = arg;
    new ProcessBuilder(c).start(); //?78
  }
  static void b(String arg, boolean on) throws IOException {
    List<String> l = new ArrayList<String>();
    l.add("/usr/bin/env");
    l.add("/bin/cp");
    for (String v : Arrays.asList(arg)) { l.add(v); }
    new ProcessBuilder(l).start(); //=78
    List<String> m = new ArrayList<String>();
    m.add("/usr/bin/env");
    for (String v : Arrays.asList(arg)) { m.add(v); }
    new ProcessBuilder(m).start(); //?78
    List<String> n = new ArrayList<String>();
    n.add("/bin/cp");
    n.addAll(Arrays.asList("-r"));
    n.add(arg);
    new ProcessBuilder(n).start(); //=78
    for (String v : Arrays.asList(arg)) { n.set(0, v); }
    new ProcessBuilder(n).start(); //?78
    List<String> k = new ArrayList<String>();
    k.add("/bin/sh");
    k.addAll(Arrays.asList("-c", arg));
    new ProcessBuilder(k).start(); //?78
  }
}
"#,
    );
}

#[test]
fn a_started_process_runs_the_command_it_was_given() {
    check_body(
        r#"
        ProcessBuilder a = new ProcessBuilder();
        a.command("sh", "-c", "ls");
        Process p1 = a.start(); //=78
        ProcessBuilder b = new ProcessBuilder();
        b.command("sh", "-c", t); //+78
        Process p2 = b.start(); //?78
        ProcessBuilder c = new ProcessBuilder("sh", "-c", "ls");
        c.environment().put("PATH", t);
        Process p3 = c.start(); //?78
        ProcessBuilder d = new ProcessBuilder();
        d.command("sh", "-c", host);
        Process p4 = d.start(); //?78
        "#,
    );
}

#[test]
fn enum_names_and_fixed_private_fields_are_constant() {
    check(
        r#"
class A {
  enum Kind { TOP, LOW }
  private static String table = "items";
  private static String changed = "items";
  public static String open = "items";
  private static final String BASE = "it" + "ems";
  void set(String v) { changed = v; }
  void a(Statement st, Kind k) throws Exception {
    st.executeQuery("select " + Kind.TOP); //=89
    st.executeQuery("select " + Kind.LOW.toString()); //=89
    st.executeQuery("select " + Kind.OTHER); //?89
    st.executeQuery("select " + table); //=89
    st.executeQuery("select " + BASE); //=89
    st.executeQuery("select " + changed); //?89
    st.executeQuery("select " + open); //?89
  }
}
"#,
    );
}

#[test]
fn helpers_that_return_a_hardened_parser_are_trusted() {
    check(
        r#"
class A {
  private Kryo safeKryo() { Kryo k = new Kryo(); k.setRegistrationRequired(true); return k; }
  private Kryo openKryo() { Kryo k = new Kryo(); k.setRegistrationRequired(false); return k; }
  private static DocumentBuilderFactory safeFactory() throws Exception {
    DocumentBuilderFactory f = DocumentBuilderFactory.newInstance();
    f.setFeature("http://apache.org/xml/features/disallow-doctype-decl", true);
    return f;
  }
  private static final ThreadLocal<DocumentBuilder> SAFE = new ThreadLocal<DocumentBuilder>() {
    protected DocumentBuilder initialValue() {
      try {
        DocumentBuilderFactory f = safeFactory();
        return f.newDocumentBuilder();
      } catch (Exception e) { throw new RuntimeException(e); }
    }
  };
  private static final ThreadLocal<DocumentBuilder> OPEN = new ThreadLocal<DocumentBuilder>() {
    protected DocumentBuilder initialValue() {
      return DocumentBuilderFactory.newInstance().newDocumentBuilder();
    }
  };
  void a(Socket s) throws Exception {
    Kryo k = safeKryo();
    k.readClassAndObject(new Input(s.getInputStream())); //=502
  }
  void b(Socket s) throws Exception {
    Kryo k = openKryo();
    k.readClassAndObject(new Input(s.getInputStream())); //+502
  }
  void c(Socket s) throws Exception {
    KryoPool pool = new KryoPool.Builder(this::safeKryo).softReferences().build();
    Kryo k = pool.borrow();
    k.readClassAndObject(new Input(s.getInputStream())); //-502
  }
  void d(Socket s) throws Exception {
    KryoPool pool = new KryoPool.Builder(this::openKryo).softReferences().build();
    Kryo k = pool.borrow();
    k.readClassAndObject(new Input(s.getInputStream())); //+502
  }
  void e(Socket s) throws Exception {
    DocumentBuilder b = SAFE.get();
    b.parse(s.getInputStream()); //=611
  }
  void f(Socket s) throws Exception {
    DocumentBuilder b = OPEN.get();
    b.parse(s.getInputStream()); //+611
  }
  void g(Socket s) throws Exception {
    DocumentBuilderFactory f = safeFactory();
    f.newDocumentBuilder().parse(s.getInputStream()); //=611
  }
}
"#,
    );
}

#[test]
fn transformers_parse_only_what_they_are_given() {
    check(
        r#"
class A {
  void a(Socket s) throws Exception {
    TransformerFactory tf = TransformerFactory.newInstance();
    Transformer t = tf.newTransformer(); //=611
    XMLReader r = XMLReaderFactory.createXMLReader();
    r.setFeature("http://xml.org/sax/features/external-general-entities", false);
    r.setFeature("http://xml.org/sax/features/external-parameter-entities", false);
    r.setFeature("http://apache.org/xml/features/nonvalidating/load-external-dtd", false);
    SAXSource src = new SAXSource(r, new InputSource(s.getInputStream()));
    t.transform(src, null); //=611
    tf.newTransformer(src); //=611
    SAXSource late = new SAXSource(new InputSource(s.getInputStream()));
    late.setXMLReader(r);
    t.transform(late, null); //=611
  }
  void b(Socket s) throws Exception {
    TransformerFactory tf = TransformerFactory.newInstance();
    Transformer t = tf.newTransformer();
    t.transform(new StreamSource(s.getInputStream()), null); //+611
    tf.newTransformer(new StreamSource(s.getInputStream())); //+611
    XMLReader r = XMLReaderFactory.createXMLReader();
    r.setFeature("http://xml.org/sax/features/external-general-entities", false);
    t.transform(new SAXSource(r, new InputSource(s.getInputStream())), null); //+611
  }
  void c(Socket s) throws Exception {
    TransformerFactory tf = TransformerFactory.newInstance();
    tf.setAttribute(XMLConstants.ACCESS_EXTERNAL_DTD, "");
    tf.setAttribute(XMLConstants.ACCESS_EXTERNAL_STYLESHEET, "");
    Transformer t = tf.newTransformer();
    t.transform(new StreamSource(s.getInputStream()), null); //=611
    tf.newTransformer(new StreamSource(s.getInputStream())); //=611
  }
  void d(Socket s) throws Exception {
    TransformerFactory tf = TransformerFactory.newInstance();
    tf.setAttribute(XMLConstants.ACCESS_EXTERNAL_DTD, "");
    tf.newTransformer(new StreamSource(s.getInputStream())); //+611
  }
}
"#,
    );
}

#[test]
fn flexjson_with_a_fixed_root_class_is_safe() {
    check_body(
        r#"
        new JSONDeserializer<P>().use(new ExistingObjectFactory(new P()), "abc", null).deserialize(t); //-502
        new JSONDeserializer<P>().use(new ExistingObjectFactory(new P()), "abc").deserialize(t); //+502
        JSONDeserializer<P> d = new JSONDeserializer<P>();
        d.use(null, P.class);
        d.deserialize(t); //-502
        JSONDeserializer<P> e = new JSONDeserializer<P>();
        e.use("abc", P.class);
        e.deserialize(t); //+502
        "#,
    );
}

#[test]
fn ldap_passwords_and_unread_files_are_not_sinks() {
    check(
        r#"
class A {
  void a(HttpServletRequest req, LdapTemplate c) {
    String t = req.getParameter("t");
    String pw = req.getParameter("p");
    c.authenticate(LdapQueryBuilder.query().filter("(uid={0})", t), pw); //-90
    c.authenticate("dc=x", "(uid=" + t + ")", pw); //+90
  }
  void b(HttpServletRequest req) throws Exception {
    File f = new File(req.getParameter("t")); //-22
    String base = f.getName();
    File g = new File(req.getParameter("t")); //+22
    g.delete();
  }
}
"#,
    );
}

pub(super) fn project(files: &[(&str, &str)]) -> (tempfile::TempDir, ProjectIndex) {
    let dir = tempfile::tempdir().expect("temp dir");
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).expect("write source");
    }
    let index = build_project_index(dir.path(), None, None);
    (dir, index)
}

#[test]
fn constants_of_other_classes_are_known() {
    let (_dir, index) = project(&[(
        "Paths2.java",
        r#"package p;
public class Paths2 {
  public static final String HOME = System.getProperty("user.dir") + File.separator;
  public static final String DATA = HOME + "data" + File.separator;
  public static final String FROM_ENV = System.getenv("DATA");
  public static String open = "x";
}
"#,
    )]);
    check_in(
        r#"package p;
class A {
  void a(HttpServletRequest req) throws Exception {
    new FileInputStream(Paths2.DATA + "x.txt"); //=22
    new FileInputStream(p.Paths2.DATA + "x.txt"); //=22
    new FileInputStream(Paths2.FROM_ENV + "x.txt"); //?22
    new FileInputStream(Paths2.open + "x.txt"); //?22
    new FileInputStream(Paths2.DATA + req.getParameter("t")); //+22
  }
}
"#,
        &index,
    );
}

#[test]
fn an_interface_call_on_a_constant_joins_every_implementation() {
    let (_dir, index) = project(&[
        ("Thing.java", "package p;\npublic interface Thing { String run(String s); }\n"),
        ("One.java", "package p;\npublic class One implements Thing { public String run(String s) { String r = s; return r; } }\n"),
        ("Two.java", "package p;\npublic class Two extends Base implements Thing { public String run(String s) { if (s == null) return \"\"; return new StringBuilder(s).toString(); } }\n"),
        ("Other.java", "package p;\npublic interface Other { String run(String s); }\n"),
        ("Env.java", "package p;\npublic class Env implements Other { public String run(String s) { return System.getenv(s); } }\n"),
    ]);
    check_in(
        r#"package p;
class A {
  void a(HttpServletRequest req, Statement st, Thing thing, Other other) throws Exception {
    st.executeQuery("select " + thing.run("x")); //=89
    st.executeQuery("select " + thing.run(req.getParameter("t"))); //+89
    st.executeQuery("select " + other.run("x")); //?89
  }
}
"#,
        &index,
    );
}

#[test]
fn a_file_descriptor_and_a_null_assignment_are_not_paths() {
    check_body(
        r#"
        new FileOutputStream(new FileInputStream("/srv/a").getFD()); //=22
        new FileOutputStream(new FileInputStream(t).getFD()); //?22
        FileOutputStream out = new FileOutputStream("/srv/" + t); //?22
        out = null; //=22
        out = open(t); //?22
        "#,
    );
}

#[test]
fn a_fixed_class_path_file_is_a_fixed_command() {
    check(
        r#"
class A {
  static String tool(String name, ClassLoader loader) throws Exception {
    URL url = loader.getResource(name);
    return new File(url.toURI().getPath()).getAbsolutePath();
  }
  void h(HttpServletRequest req) throws Exception {
    Runtime r = Runtime.getRuntime();
    r.exec(tool("run.sh", A.class.getClassLoader())); //=78
    r.exec(tool(req.getParameter("t"), A.class.getClassLoader())); //?78
  }
}
"#,
    );
}

#[test]
fn a_formatted_response_checks_every_argument() {
    check_body(
        r#"
        Object[] fixed = {"a", "b"};
        Object[] open = {"a", t};
        res.getWriter().format(java.util.Locale.US, "x", fixed); //=79
        res.getWriter().format(java.util.Locale.US, "x", open); //?79
        res.getWriter().printf(java.util.Locale.US, t, fixed); //?79
        "#,
    );
}

#[test]
fn a_fixed_word_added_to_a_command_is_safe() {
    check_body(
        r#"
        List<String> cmd = new ArrayList<String>();
        cmd.add("sh"); //=78
        cmd.add("-c"); //=78
        cmd.add("echo " + t); //?78
        cmd.add(id); //=78
        cmd.add(host); //?78
        "#,
    );
}

#[test]
fn a_file_uri_keeps_its_parts() {
    check_body(
        r#"
        URI fixed = new URI("file", null, "/srv/" + "a", null, null);
        new File(fixed); //=22
        URI open = new URI("file", null, "/srv/" + t, null, null);
        new File(open); //?22
        "#,
    );
}

#[test]
fn paths_declared_with_var_can_be_checked() {
    check(
        r#"
class A {
  void a(HttpServletRequest req) throws Exception {
    var root = getFileRoot();
    var out = root.resolve(req.getParameter("t")).normalize();
    if (!out.startsWith(root)) { return; }
    Files.delete(out); //-22
    var dir = out.getParent();
    Files.createDirectories(dir); //-22
  }
  void b(HttpServletRequest req) throws Exception {
    var root = getFileRoot();
    var out = root.resolve(req.getParameter("t"));
    if (!out.startsWith(root)) { return; }
    Files.delete(out); //+22
  }
  void c(HttpServletRequest req) throws Exception {
    var root = Path.of(req.getParameter("r"));
    var out = root.resolve(req.getParameter("t")).normalize();
    if (!out.startsWith(root)) { return; }
    Files.delete(out); //+22
  }
}
"#,
    );
}

#[test]
fn a_parser_made_safe_in_the_constructor_stays_safe() {
    let class = |feature: &str, mark: &str| {
        check(&format!(
            r#"
class A {{
  private final DocumentBuilder builder;
  A() {{
    try {{
      DocumentBuilderFactory f = DocumentBuilderFactory.newInstance();
      f.setFeature("{feature}", true);
      builder = f.newDocumentBuilder();
    }} catch (ParserConfigurationException e) {{
      throw new RuntimeException(e);
    }}
  }}
  void a(HttpServletRequest req) throws Exception {{
    Document d = builder.parse(req.getInputStream()); //{mark}611
  }}
}}
"#
        ));
    };
    class("http://apache.org/xml/features/disallow-doctype-decl", "-");
    class("http://example.com/other", "+");
}

#[test]
fn what_another_class_returns_is_not_known_to_be_a_link() {
    check(
        r#"
class A {
  void a(HttpServletRequest req, HttpServletResponse res) throws Exception {
    res.sendRedirect(provider.handleCallback(req.getQueryString())); //-601 ?601
    res.sendRedirect(req.getQueryString().trim()); //+601
    st.executeQuery("SELECT " + provider.find(req.getParameter("q"))); //+89
  }
}
"#,
    );
}

#[test]
fn a_folder_check_holds_in_every_form() {
    let file = |body: &str| {
        check(&format!(
            "class A {{\n  private final Path root = Paths.get(\"/srv/up\").toAbsolutePath().normalize();\n  void a(HttpServletRequest req) throws Exception {{\n    String n = req.getParameter(\"n\");\n{body}\n  }}\n}}\n"
        ));
    };
    // Two files checked at once.
    file("Path a = root.resolve(n).normalize();\nPath b = root.resolve(\".\" + n).normalize();\nif (!a.startsWith(root) || !b.startsWith(root)) { throw new IOException(); }\nFiles.write(a, x); //-22\nFiles.move(a, b); //-22");
    file("Path a = root.resolve(n).normalize();\nPath b = root.resolve(\".\" + n).normalize();\nif (!a.startsWith(root) && !b.startsWith(root)) { throw new IOException(); }\nFiles.write(a, x); //+22");
    // The folder is checked first and is a variable of the function.
    file("Path dir = root.resolve(req.getParameter(\"d\")).normalize();\nif (!dir.getParent().equals(root)) { throw new IOException(); }\nPath a = dir.resolve(n).normalize();\nif (!a.startsWith(dir)) { throw new IOException(); }\nFiles.write(a, x); //-22");
    file("Path dir = root.resolve(req.getParameter(\"d\")).normalize();\nPath a = dir.resolve(n).normalize();\nif (!a.startsWith(dir)) { throw new IOException(); }\nFiles.write(a, x); //+22");
    file("Path dir = root.resolve(req.getParameter(\"d\"));\nif (!dir.getParent().equals(root)) { throw new IOException(); }\nFiles.write(dir, x); //+22");
    file("Path own = Paths.get(n);\nPath dir = own.resolve(n).normalize();\nif (!dir.getParent().equals(own)) { throw new IOException(); }\nFiles.write(dir, x); //+22");
    // Each new name is checked again.
    file("Path a = root.resolve(n).normalize();\nif (!a.startsWith(root)) { throw new IOException(); }\nwhile (!tryCreate(a)) {\n  a = root.resolve(n + i).normalize();\n  if (!a.startsWith(root)) { throw new IOException(); }\n}\nFiles.write(a, x); //-22");
    file("Path a = root.resolve(n).normalize();\nif (!a.startsWith(root)) { throw new IOException(); }\nwhile (!tryCreate(a)) {\n  a = root.resolve(req.getParameter(\"m\")).normalize();\n}\nFiles.write(a, x); //+22");
}

#[test]
fn a_helper_that_checks_the_folder_returns_a_checked_path() {
    let class = |check_dir: &str, check_file: &str, mark: &str| {
        check(&format!(
            r#"
@RestController
class A {{
  private final Path temp;
  A(Env env) {{ this.temp = Paths.get(env.dir()); }}
  @GetMapping("/a")
  void a(@RequestParam String id, @RequestParam String name) throws Exception {{
    Path dir = folder(id);
    Path p = dir.resolve(name).normalize().toAbsolutePath();
    if (!p.startsWith(dir)) {{ throw new IOException(); }}
    Files.deleteIfExists(p); //{mark}22
    Path q = file(id, name);
    Files.deleteIfExists(q); //{mark}22
  }}
  private Path folder(String id) {{
    Path base = temp.normalize().toAbsolutePath();
    Path dir = base.resolve(id).normalize().toAbsolutePath();
    {check_dir}
    return dir;
  }}
  private Path file(String id, String name) throws IOException {{
    Path dir = folder(id);
    Path p = dir.resolve(name).normalize().toAbsolutePath();
    {check_file}
    return p;
  }}
}}
"#
        ));
    };
    let dir = "if (!dir.startsWith(base)) { throw new IllegalArgumentException(\"x\"); }";
    let file = "if (!p.startsWith(dir)) { throw new IOException(\"x\"); }";
    class(dir, file, "-");
    class("", file, "+");
}

#[test]
fn a_public_helper_nobody_overrides_is_what_runs() {
    let spool = |extends: &str| {
        let (_dir, index) = project(&[
            ("Base.java", "package p;\npublic class Base { }\n"),
            ("Sub.java", extends),
            ("Spool.java", "package p;\npublic class Spool { }\n"),
        ]);
        let mark = if extends.contains("extends Spool") {
            "+"
        } else {
            "-"
        };
        check_in(
            &format!(
                r#"package p;
public class Spool {{
  private final Path root;
  public Spool(Path root) {{ this.root = root.toAbsolutePath().normalize(); }}
  public Path dirFor(String id) {{
    Path dir = root.resolve(id).normalize();
    if (!dir.getParent().equals(root)) {{ throw new IllegalArgumentException("x"); }}
    return dir;
  }}
  public Path open(String id) {{ return root.resolve(id); }}
  void a(HttpServletRequest req) throws Exception {{
    Files.delete(dirFor(req.getParameter("id"))); //{mark}22
    Files.delete(open(req.getParameter("id"))); //+22
  }}
}}
"#
            ),
            &index,
        );
    };
    spool("package p;\npublic class Sub extends Base { }\n");
    spool("package p;\npublic class Sub extends Spool { public Path dirFor(String id) { return Path.of(id); } }\n");
}

#[test]
fn what_a_helper_loses_track_of_is_still_input() {
    let (_dir, index) = project(&[("A.java", "package p;\npublic class A { }\n")]);
    check_in(
        r#"package p;
public class A {
  public String first(List<String> l) { return l.iterator().next(); }
  void a(HttpServletRequest req) throws Exception {
    new FileInputStream(first(List.of(req.getParameter("t")))); //+22
  }
}
"#,
        &index,
    );
}

#[test]
fn a_check_three_calls_away_still_counts() {
    let (_dir, index) = project(&[(
        "Spool.java",
        r#"package p;
public class Spool {
  private final Path root;
  public Spool(Path root) { this.root = root.toAbsolutePath().normalize(); }
  private Path dirFor(String id) {
    Path dir = root.resolve(id).normalize();
    if (!dir.getParent().equals(root)) { throw new IllegalArgumentException("x"); }
    return dir;
  }
  private Path open(String id) { return root.resolve(id); }
  public Path checked(String id) { return dirFor(id); }
  public Path plain(String id) { return open(id); }
}
"#,
    )]);
    check_in(
        r#"package p;
class A {
  private final Spool spool;
  private void one(String id) throws Exception { Files.delete(spool.checked(id)); /**/ //-22
  }
  private void two(String id) throws Exception { Files.delete(spool.plain(id)); //+22
  }
  void a(HttpServletRequest req) throws Exception {
    one(req.getParameter("id"));
    two(req.getParameter("id"));
  }
}
"#,
        &index,
    );
}

#[test]
fn a_name_made_from_a_hash_has_no_path_in_it() {
    check_body("Files.delete(dir.resolve(\"m-\" + UUID.nameUUIDFromBytes(t.getBytes(UTF_8)))); //-22\nFiles.delete(dir.resolve(\"m-\" + t)); //+22");
}

#[test]
fn a_folder_the_caller_chose_is_enough_for_a_name() {
    check(
        r#"
class A {
  private void store(Path folder, MultipartFile file) throws Exception {
    Path p = folder.resolve(file.getOriginalFilename()).normalize().toAbsolutePath();
    Files.deleteIfExists(p); //+22
    if (!p.startsWith(folder)) { throw new IOException("x"); }
    Files.deleteIfExists(p); //-22 ?22
  }
}
"#,
    );
}

#[test]
fn a_checked_folder_from_its_real_path_is_safe() {
    check(
        r#"
@RestController
class A {
  @Value("${dir}") private String models;
  private Path modelDir() { return Paths.get(models); }
  @GetMapping("/a")
  void a(@RequestParam String id, @RequestParam String other) throws Exception {
    Path base = modelDir().toRealPath();
    Path target = base.resolve(id + ".onnx").normalize();
    if (!target.startsWith(base)) { throw new IOException("x"); }
    Files.deleteIfExists(target); //-22
    Files.deleteIfExists(base.resolve(id + ".tmp")); //-22
    Files.deleteIfExists(base.resolve(other + ".onnx")); //+22
  }
}
"#,
    );
}

#[test]
fn what_skips_a_round_of_the_loop_is_not_there_after_the_check() {
    check(
        r#"
class A {
  void a(HttpServletRequest req) throws Exception {
    for (String p : req.getParameterValues("p")) {
      if (!p.matches("[a-z]+")) continue;
      new FileInputStream("/d/" + p); //-22
    }
    String last = "a";
    for (String p : req.getParameterValues("p")) {
      if (!p.matches("[a-z]+")) { last = p; break; }
    }
    new FileInputStream("/d/" + last); //+22
    for (String p : req.getParameterValues("p")) {
      if (!p.matches("[a-z]+")) { log(p); }
      new FileInputStream("/d/" + p); //+22
    }
    for (String p : req.getParameterValues("p")) {
      String q = "a";
      switch (k) { case 1: if (z) { q = p; break; } }
      new FileInputStream("/d/" + q); //+22
    }
  }
}
"#,
    );
}
