//! Java sinks and sources, each with a safe case and its unsafe twin. Markers as in
//! `java_rules_tests`.

use super::java_rules_tests::{check, check_body};

/// Wraps methods in a Spring controller with a redirect helper in its base class.
fn check_views(methods: &str) {
    check(&format!(
        "class Base {{\n  protected String redirect(String p) {{\n    return \"redirect:\" + p;\n  }}\n}}\n@Controller\nclass C extends Base {{\n{methods}\n}}\n"
    ));
}

#[test]
fn spring_view_names_can_redirect_and_forward() {
    check_views(
        r#"
  @GetMapping("/a")
  public String a(HttpServletRequest req, boolean on) {
    String t = req.getParameter("t");
    if (on) return "redirect:" + t; //+601
    if (on) return "redirect:" + t + "?x=1"; //+601
    if (on) return "redirect:" + ("/" + t); //+601
    if (on) return "redirect:/account?tab=" + t; //-601
    if (on) return "redirect:/account" + ("/" + t); //-601
    if (on) return "redirect:https://example.com/" + t; //-601
    if (on) return "home:" + t; //-601
    if (on) return "home" + "redirect:" + t; //-601
    if (on) return redirect(t); //+601
    if (on) return redirect("/account"); //-601
    if (on) return String.format("redirect:%s", t); //+601
    if (on) return String.format("redirect:/a/%s", t); //-601
    if (on) return on ? "redirect:" + t : "home"; //+601
    if (on) return "forward:" + t; //+22
    if (on) return "forward:/find?q=" + t; //-22
    return "home";
  }
  @GetMapping("/b")
  public ModelAndView b(HttpServletRequest req, boolean on) {
    String t = req.getParameter("t");
    if (on) return new ModelAndView("redirect:" + t); //+601
    if (on) return new ModelAndView(redirect(t)); //+601
    if (on) return new ModelAndView("home", "next", "redirect:" + t); //-601
    new ModelAndView("redirect:" + t); //-601
    String name;
    if (on) {
      name = "redirect:" + t; //+601
    } else {
      name = "home";
    }
    return new ModelAndView(name);
  }
  @GetMapping("/c")
  public String c(HttpServletRequest req) {
    String name = "redirect:" + req.getParameter("t"); //-601
    name = "home";
    return name;
  }
  @GetMapping("/d")
  public RedirectView d(HttpServletRequest req) {
    RedirectView view = new RedirectView();
    view.setUrl(req.getParameter("t")); //+601
    return view;
  }
  @GetMapping("/e")
  public RedirectView e(HttpServletRequest req) {
    RedirectView view = new RedirectView();
    view.setUrl(req.getParameter("t")); //-601
    return new RedirectView("/account");
  }
  @ResponseBody
  @GetMapping("/f")
  public String f(HttpServletRequest req) {
    return "redirect:" + req.getParameter("t"); //-601
  }
  public String helper(HttpServletRequest req) {
    return "redirect:" + req.getParameter("t"); //-601
  }
"#,
    );
}

#[test]
fn a_view_name_taken_from_the_request_is_reported() {
    check_views(
        r#"
  @GetMapping("/a")
  public ModelAndView a(String url, @Value("x") String own, Model model) {
    ModelAndView view = new ModelAndView();
    view.setViewName(url); //+22
    view.setViewName(own); //-22
    view.setViewName("pages/" + url); //-22
    return new ModelAndView(url); //+22
  }
"#,
    );
}

#[test]
fn handler_parameters_come_from_the_request() {
    check(
        r#"
@RestController
class A {
  @GetMapping("/a")
  void a(String url, @Value("x") String own, int id, Statement st) throws Exception {
    st.executeQuery("select " + url); //+89
    st.executeQuery("select " + own); //-89
    st.executeQuery("select " + id); //=89
  }
  void b(String url, Statement st) throws Exception {
    st.executeQuery("select " + url); //-89
  }
  @POST
  void c(String body, Statement st) throws Exception {
    st.executeQuery("select " + body); //+89
  }
}
"#,
    );
}

#[test]
fn returned_text_is_xss_unless_browsers_do_not_render_it() {
    check(
        r#"
@RestController
class A {
  @GetMapping("/a")
  public String a(String t) {
    return "hello " + t; //+79
  }
  @GetMapping(value = "/b", produces = "application/json")
  public String b(String t) {
    return "hello " + t; //-79
  }
  @GetMapping("/c")
  public String c(String t) {
    return HtmlUtils.htmlEscape(t); //-79
  }
  @GetMapping("/d")
  public String d(String t) {
    return service.find(t); //-79
  }
  @GetMapping("/e")
  public ResponseEntity<String> e(String t, boolean on) {
    if (on) return ResponseEntity.ok(t); //+79
    if (on) return ResponseEntity.ok().body("x" + t); //+79
    if (on) return new ResponseEntity<String>(t, HttpStatus.OK); //+79
    if (on) return ResponseEntity.ok().contentType(MediaType.TEXT_HTML).body(t); //+79
    if (on) return ResponseEntity.ok().contentType(MediaType.TEXT_PLAIN).body(t); //-79
    if (on) return ResponseEntity.ok().contentType(typeOf(t)).body(t); //-79
    ResponseEntity.BodyBuilder json = ResponseEntity.ok().contentType(MediaType.APPLICATION_JSON);
    return json.body(t); //-79
  }
  @GetMapping("/f")
  public ResponseEntity<Dto> f(String t) {
    return ResponseEntity.ok(new Dto(t)); //-79
  }
  @GetMapping(value = "/g", produces = MediaType.APPLICATION_JSON_VALUE)
  public ResponseEntity<String> g(String t) {
    return ResponseEntity.ok().contentType(MediaType.TEXT_HTML).body(t); //+79
  }
}
@Controller
class B {
  @GetMapping("/a")
  public String a(String t) {
    return "page/" + t; //-79
  }
}
@Path("/p")
@Produces("text/html")
class P {
  @GET
  public Response a(@QueryParam("t") String t, boolean on) {
    if (on) return Response.ok(t).build(); //+79
    if (on) return Response.ok(t, "application/json").build(); //-79
    if (on) return Response.ok(MediaType.TEXT_HTML).entity(t).build(); //+79
    return Response.ok().entity(t).type(MediaType.APPLICATION_JSON).build(); //-79
  }
  @GET
  @Produces(MediaType.APPLICATION_JSON)
  public String b(@QueryParam("t") String t) {
    return t; //-79
  }
  @GET
  public String c(@QueryParam("t") String t) {
    return t; //+79
  }
}
"#,
    );
}

#[test]
fn an_overridable_helper_that_returns_request_data_is_a_source() {
    check(
        r#"
class A {
  static HttpServletRequest request;
  public Object source() { return request.getParameter("t"); }
  public String fixed() { return "x"; }
  void a(Statement st) throws Exception {
    st.executeQuery("select " + (String) source()); //+89
    st.executeQuery("select " + fixed()); //?89
    ((File) source()).delete(); //+22
    new File(fixed()).delete(); //-22
  }
}
"#,
    );
}

#[test]
fn bytes_read_from_a_socket_are_untrusted() {
    check(
        r#"
class A {
  void a(Socket socket, Statement st) throws Exception {
    byte[] in = new byte[10];
    byte[] out = new byte[10];
    InputStream is = socket.getInputStream();
    int n = is.read(in);
    st.executeQuery(new String(in, 0, n)); //+89
    st.executeQuery(new String(out, 0, n)); //-89
  }
}
"#,
    );
}

#[test]
fn jndi_names_from_the_request_are_reported() {
    check_body(
        r#"
InitialContext ctx = new InitialContext();
ctx.lookup(t); //+74
ctx.lookup("java:comp/env/" + t); //-74
ctx.lookup("ejb/" + t); //-74
ctx.lookup("rmi:" + t); //+74
ctx.lookup("java:comp/env/jdbc"); //-74
InitialContext.doLookup(t); //+74
Cache cache = null;
cache.lookup(t); //-74
Hashtable env = new Hashtable();
env.put(Context.PROVIDER_URL, t); //+74
env.put(Context.SECURITY_PRINCIPAL, t); //-74
JMXConnectorFactory.connect(new JMXServiceURL(t)); //+74
LdapTemplate ldap = null;
ldap.lookup(t); //+74
ldap.lookup(t, (AttributesMapper) null); //-74
"#,
    );
}

#[test]
fn request_factories_and_jdbc_urls_are_outbound_requests() {
    check_body(
        r#"
HttpHost target = new HttpHost(t);
BasicHttpRequests.get(t); //+918
BasicHttpRequests.get("https://example.com/" + t); //-918
BasicHttpRequests.create("GET", new URI(t)); //+918
new SimpleHttpRequest("GET", t); //+918
new SimpleHttpRequest(t, "https://example.com/"); //-918
new RequestEntity<String>(null, new URI(t)); //+918
new RequestEntity<String>(t, null, new URI("https://example.com/")); //-918
client.execute(target, req); //+918
DriverManager.getConnection(t); //+918
DriverManager.getConnection("jdbc:h2:mem", t, t); //-918
new URLClassLoader(new URL[]{new URL(t)}); //+918
new URLClassLoader(new URL[]{new URL("https://example.com/a.jar")}); //-918
"#,
    );
}

#[test]
fn ldap_searches_check_the_base_and_filter_only() {
    check_body(
        r#"
LDAPConnection c = new LDAPConnection();
c.search("ou=a" + t, null, null, 1, 1, false, "(uid=1)"); //+90
c.search(null, "ou=a", null, null, 1, 1, false, "(uid=" + t + ")"); //+90
c.search("ou=a", null, null, 1, 1, false, "(uid=1)", "a" + t); //-90
c.search(null, "ou=a", null, null, 1, 1, false, Filter.create(t)); //+90
c.search(null, "ou=a", null, null, 1, 1, false, Filter.createEqualityFilter("uid", t)); //-90
SearchRequest s = new SearchRequest(null, "ou=a", null, null, 1, 1, false, "");
c.search(s); //-90
s.setFilter(t);
c.search(s); //+90
SearchRequest s2 = new SearchRequest("ou=a", null, "(uid=1)", "v", t);
c.search(s2); //-90
"#,
    );
}

#[test]
fn xpath_xslt_and_xml_libraries_are_checked() {
    check(
        r#"
import org.dom4j.Document;
import org.simpleframework.xml.core.Persister;
import javax.xml.validation.Validator;
class A {
  void a(HttpServletRequest req, Document doc, Element el, Persister p, boolean on) throws Exception {
    String t = req.getParameter("t");
    doc.selectNodes("/a[@b='" + t + "']"); //+643
    doc.selectNodes("/a[@b='c']"); //-643
    p.read(A.class, req.getInputStream()); //+611
    p.read(A.class, "<a/>"); //-611
    SchemaFactory sf = SchemaFactory.newInstance("x");
    sf.newSchema(new StreamSource(req.getInputStream())); //+611
    sf.setProperty(XMLConstants.ACCESS_EXTERNAL_DTD, "");
    sf.newSchema(new StreamSource(req.getInputStream())); //+611
    sf.setProperty(XMLConstants.ACCESS_EXTERNAL_SCHEMA, "");
    sf.newSchema(new StreamSource(req.getInputStream())); //-611
    XMLReader r = XMLReaderFactory.createXMLReader();
    r.parse(new InputSource(req.getInputStream())); //+611
    r.setFeature("http://apache.org/xml/features/disallow-doctype-decl", true);
    r.parse(new InputSource(req.getInputStream())); //-611
    TransformerFactory f = TransformerFactory.newInstance();
    f.newTransformer(new StreamSource(req.getInputStream())); //+74
    f.newTransformer(new StreamSource("fixed.xsl")); //-74
    f.newTransformer().transform(new StreamSource(req.getInputStream()), null); //-74
    f.setFeature(XMLConstants.FEATURE_SECURE_PROCESSING, true);
    f.newTransformer(new StreamSource(req.getInputStream())); //-74
    TransformerFactory.newInstance().newTemplates(new StreamSource(req.getInputStream())); //+74
    SecureTransformerFactory.newInstance().newTransformer(new StreamSource(req.getInputStream())); //-611
  }
}
"#,
    );
}

#[test]
fn readers_that_build_any_class_are_reported() {
    check(
        r#"
import com.cedarsoftware.util.io.JsonReader;
import com.esotericsoftware.yamlbeans.YamlReader;
import com.alibaba.fastjson.JSON;
class A {
  void a(HttpServletRequest req) throws Exception {
    String t = req.getParameter("t");
    JsonReader.jsonToJava(t); //+502
    JsonReader.jsonToJava(t, maps); //-502
    JsonReader a = new JsonReader(t, null);
    a.readObject(); //+502
    JsonReader b = new JsonReader(t, maps);
    b.readObject(); //-502
    YamlReader y = new YamlReader(t);
    y.read(); //+502
    JSON.parseObject(t); //-502
    JSON.parseObject(t, Dto.class); //-502
    JSON.parse("{}"); //-502
  }
}
"#,
    );
}

#[test]
fn file_contents_are_not_paths() {
    check_body(
        r#"
Path p = Paths.get("/srv/a.txt");
Files.write(p, t.getBytes()); //-22
Files.write(Paths.get(t), new byte[1]); //+22
Files.writeString(p, t); //-22
Files.copy(req.getInputStream(), p); //-22
Files.copy(p, Paths.get(t)); //+22
Files.createDirectory(Paths.get(t)); //+22
FileUtils.write(new File("/srv/a"), t); //-22
"#,
    );
}

#[test]
fn a_folder_check_without_a_separator_is_reported() {
    check(
        r#"
class A {
  void a(File child, File parent, String name) throws Exception {
    if (!child.getCanonicalPath().startsWith(parent.getCanonicalPath())) throw new Exception(); //+22
    if (!child.getCanonicalPath().startsWith(parent.getCanonicalPath() + File.separator)) throw new Exception(); //-22
    if (!child.getCanonicalFile().toPath().startsWith(parent.getCanonicalFile().toPath())) throw new Exception(); //-22
    String path = child.getCanonicalPath();
    String base = parent.getCanonicalPath();
    String full = parent.getCanonicalPath() + File.separator;
    if (!path.startsWith(base)) throw new Exception(); //+22
    if (!path.startsWith(full)) throw new Exception(); //-22
    if (!name.startsWith(base)) throw new Exception(); //-22
    if (!path.startsWith("/srv/up")) throw new Exception(); //+22
    if (!path.startsWith("/srv/up/")) throw new Exception(); //-22
    if (path.startsWith("/proc")) throw new Exception(); //-22
    String fixed = parent.getCanonicalPath();
    if (!fixed.endsWith("/")) fixed += "/";
    if (!path.startsWith(fixed)) throw new Exception(); //-22
  }
}
"#,
    );
}

#[test]
fn a_location_header_redirects() {
    check_body(
        r#"
res.setHeader("Location", t); //+601
res.setHeader("Location", "/home?x=" + t); //-601
res.setHeader("X-Name", t); //-601
"#,
    );
}

#[test]
fn helpers_are_found_in_the_calling_class_first() {
    check_views(
        r#"
  @GetMapping("/a")
  public String a(HttpServletRequest req, boolean on) {
    String prefix = "redirect:";
    if (on) return prefix + req.getParameter("t"); //+601
    return go(req.getParameter("t")); //+601
  }
  String go(String path) { return "redirect:" + path; }
}
@Controller
class Other extends Base {
  @GetMapping("/b")
  public String b(HttpServletRequest req, boolean on) {
    if (on) return leave(req.getParameter("t")); //+601
    return go(req.getParameter("t")); //-601
  }
  String go(String path) { return "view:" + path; }
}
class Base {
  String leave(String path) { return "redirect:" + path; }
}
class Unrelated {
  String leave(String path) { return "view:" + path; }
"#,
    );
}

#[test]
fn a_model_attribute_is_not_a_view_name() {
    check_views(
        r#"
  @ModelAttribute("v")
  @GetMapping("/a")
  public String a(HttpServletRequest req) {
    return "redirect:" + req.getParameter("t"); //-601
  }
  @GetMapping("/b")
  public String b(HttpServletRequest req, @ModelAttribute("v") String v) {
    return "redirect:" + req.getParameter("t"); //+601
  }
"#,
    );
}

#[test]
fn only_the_code_of_a_groovy_source_unit_runs() {
    let unit = |code: &str| {
        format!("    {{\n    CompilationUnit cu = new CompilationUnit();\n    {code}\n    }}\n")
    };
    let body = [
        "cu.addSource(new SourceUnit(t, \"safe\", null, null, null));\n    cu.compile(); //-94",
        "cu.addSource(new SourceUnit(\"name\", t, null, null, null));\n    cu.compile(); //+94",
        "SourceUnit a = SourceUnit.create(t, \"safe\", 0);\n    cu.addSource(a);\n    cu.compile(); //-94",
        "SourceUnit b = SourceUnit.create(\"name\", t, 0);\n    cu.addSource(b);\n    cu.compile(); //+94",
    ]
    .map(unit)
    .concat();
    check(&format!(
        "import org.codehaus.groovy.control.*;\nclass A {{\n  void h(HttpServletRequest req) {{\n    String t = req.getParameter(\"t\");\n{body}  }}\n}}\n"
    ));
}

#[test]
fn spel_in_a_simple_context_is_safe() {
    check_body(
        r#"
        Expression a = new SpelExpressionParser().parseExpression(t); //-94
        SimpleEvaluationContext limited = SimpleEvaluationContext.forReadOnlyDataBinding().build();
        a.getValue(limited);
        a.getValue(limited, id);
        Expression b = new SpelExpressionParser().parseExpression(t); //+94
        b.getValue(limited);
        b.getValue();
        Expression c = new SpelExpressionParser().parseExpression(t); //+94
        StandardEvaluationContext full = new StandardEvaluationContext();
        c.getValue(full);
        Expression d = new SpelExpressionParser().parseExpression(t); //+94
        run(d);
        "#,
    );
}

#[test]
fn ldap_filter_nodes_escape_their_value() {
    check_body(
        r#"
        LdapConnection c = connect();
        SearchRequest a = new SearchRequestImpl();
        a.setFilter(new EqualityNode<String>("uid", t));
        c.search(a); //-90
        SearchRequest b = new SearchRequestImpl();
        b.setFilter("(uid=" + t + ")");
        c.search(b); //+90
        "#,
    );
}

#[test]
fn fastjson_builds_any_class_only_when_told_to() {
    check(
        r#"
import com.alibaba.fastjson.JSON;
import com.alibaba.fastjson.parser.ParserConfig;
class A {
  void a(HttpServletRequest req) {
    ParserConfig.getGlobalInstance().setAutoTypeSupport(true);
    JSON.parseObject(req.getParameter("t")); //+502
  }
}
"#,
    );
}

#[test]
fn spel_that_is_only_parsed_runs_nothing() {
    check_body(
        r#"
        SpelNode a = ((SpelExpression) new SpelExpressionParser().parseExpression(t)).getAST(); //-94
        Object b = ((SpelExpression) new SpelExpressionParser().parseExpression(t)).getValue(); //+94
        "#,
    );
}

#[test]
fn text_written_to_a_file_is_not_an_answer() {
    check_body(
        r#"
        PrintWriter log = new PrintWriter(new FileWriter(host));
        log.println(t); //-79
        try (PrintWriter list = new PrintWriter("list.txt")) {
            list.println(t); //-79
        }
        PrintWriter out = res.getWriter();
        out.println(t); //+79
        PrintWriter raw = new PrintWriter(res.getOutputStream());
        raw.println(t); //+79
        "#,
    );
    let tool = |more: &str, mark: &str| {
        check(&format!(
            r#"
class A {{
  void main(File in, File to) throws IOException {{ copy(in, new PrintWriter(to)); }}
  void copy(File in, PrintWriter to) throws IOException {{
    Scanner lines = new Scanner(in);
    to.println(lines.nextLine()); //{mark}
  }}
  {more}
}}
"#
        ));
    };
    tool("", "-79");
    tool("void doGet(HttpServletResponse res) { }", "+79");
}
