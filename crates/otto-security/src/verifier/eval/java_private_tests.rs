//! Values that cross private methods and fields of one file, and sinks added with them.

use super::java_rules_tests::{check, check_body};

#[test]
fn private_methods_get_what_every_caller_passes() {
    check(
        r#"
class A {
  private void fixed(String d) { st.executeQuery("select " + d); } //=89
  private void mixed(String d) { st.executeQuery("select " + d); } //?89
  private void sent(String d) { st.executeQuery("select " + d); } //+89
  private void shared(String d) { st.executeQuery("select " + d); } //?89
  private void changed(String d) { d = load(); st.executeQuery("select " + d); } //?89
  void open(String d) { st.executeQuery("select " + d); } //?89
  void a(HttpServletRequest req, String other) {
    String data = "foo";
    fixed(data);
    this.fixed("bar");
    mixed(data);
    mixed(other);
    sent(req.getParameter("t"));
    shared(data);
    changed(data);
    open(data);
  }
  void b() { use(this::shared); }
}
"#,
    );
}

#[test]
fn private_fields_hold_what_the_file_writes_to_them() {
    check(
        r#"
class A {
  private String sent;
  private String fixed;
  private String mixed;
  private String bound;
  @Value("x") private String injected;
  String open;
  private void readSent() { st.executeQuery("select " + sent); } //+89
  private void readFixed() { String d = fixed; st.executeQuery("select " + d); } //=89
  private void readMixed() { st.executeQuery("select " + mixed); } //?89
  private void readBound() { st.executeQuery("select " + bound); } //?89
  private void readInjected() { st.executeQuery("select " + injected); } //?89
  private void readOpen() { st.executeQuery("select " + open); } //?89
  private void readLocal() { String sent = "a"; st.executeQuery("select " + sent); } //=89
  void a(HttpServletRequest req, String other, A peer) {
    String data = req.getParameter("t");
    sent = data;
    fixed = "foo";
    this.mixed = "foo";
    mixed = other;
    injected = "foo";
    open = "foo";
  }
}
"#,
    );
}

#[test]
fn a_loop_that_always_breaks_runs_once() {
    check_body(
        r#"
        String a = load();
        while (true) { a = "foo"; break; }
        while (true) { st.executeQuery("select " + a); break; } //=89
        String b = "foo";
        while (true) { if (on) { b = host; continue; } break; }
        st.executeQuery("select " + b); //?89
        String c = "foo";
        while (true) { if (on) { break; } c = host; break; }
        st.executeQuery("select " + c); //?89
        String d = "foo";
        while (on) { d = host; break; }
        st.executeQuery("select " + d); //?89
        "#,
    );
}

#[test]
fn an_encoded_cookie_value_cannot_split_the_response() {
    check_body(
        r#"
        Cookie a = new Cookie("lang", URLEncoder.encode(t, "UTF-8"));
        res.addCookie(a); //-113
        Cookie b = new Cookie("lang", t);
        res.addCookie(b); //+113
        Cookie c = new Cookie("lang", URLEncoder.encode(t, "UTF-8"));
        c.setValue(t);
        res.addCookie(c); //+113
        "#,
    );
}

#[test]
fn a_fixed_class_name_is_safe_to_load() {
    check_body(
        r#"
        String name = "com.a.Driver";
        Class.forName(name); //=470
        Class.forName(host); //?470
        Class.forName(t); //+470
        "#,
    );
}

#[test]
fn xml_escaping_is_enough_inside_xpath_quotes_only() {
    check_body(
        r#"
        XPath xp = XPathFactory.newInstance().newXPath();
        String u = StringEscapeUtils.escapeXml(t);
        String q = "//u[n='" + u + "' and p='" + StringEscapeUtils.escapeXml(t) + "']/s";
        xp.evaluate(q, doc); //-643
        String[] parts = t.split("||");
        String first = StringEscapeUtils.escapeXml(parts[0]);
        xp.evaluate("//u[n='" + first + "']" + "/s", doc); //=643
        xp.evaluate("//u[n='" + StringEscapeUtils.escapeXml(host) + "']" + "/s", doc); //=643
        xp.evaluate("//u[id=" + StringEscapeUtils.escapeXml(host) + "]", doc); //?643
        xp.evaluate("//u[id=" + u + "]/s", doc); //+643
        xp.evaluate("//u[n='a'" + u + "]/s", doc); //+643
        xp.evaluate("//u[n='" + StringEscapeUtils.escapeHtml4(t) + "']/s", doc); //+643
        xp.evaluate("//u[n='" + t + "']/s", doc); //+643
        "#,
    );
}

#[test]
fn a_format_string_from_the_request_is_reported() {
    check_body(
        r#"
        String a = String.format(t, "x"); //+134
        String b = String.format("%s", t); //-134
        String c = String.format(Locale.ROOT, t); //+134
        System.out.printf(t); //+134
        System.out.printf("%s%n", t); //-134
        System.out.format(t); //+134
        new SimpleDateFormat("yyyy").format(t); //-134
        "#,
    );
}

#[test]
fn a_cookie_without_the_secure_flag_is_reported() {
    check_body(
        r#"
        Cookie a = new Cookie("a", "b");
        res.addCookie(a); //+614
        Cookie b = new Cookie("a", "b");
        b.setSecure(true);
        res.addCookie(b); //-614
        Cookie c = new Cookie("a", "");
        c.setMaxAge(0);
        res.addCookie(c); //-614
        Cookie d = new Cookie("a", "b");
        protect(d);
        res.addCookie(d); //-614
        Cookie e = build();
        res.addCookie(e); //-614
        "#,
    );
}

#[test]
fn running_a_statement_prepared_from_fixed_sql_is_safe() {
    check_body(
        r#"
        PreparedStatement a = null;
        a = con.prepareStatement("select ?");
        a.execute(); //=89
        PreparedStatement b = con.prepareStatement("select " + host);
        b.execute(); //?89
        PreparedStatement c = con.prepareStatement("select ?");
        if (on) { c = con.prepareStatement("select " + host); }
        c.executeQuery(); //?89
        PreparedStatement d = build(host);
        d.execute(); //?89
        Statement e = con.createStatement();
        e.addBatch(host);
        e.executeBatch(); //?89
        "#,
    );
}

#[test]
fn a_key_written_in_the_source_is_reported() {
    check_body(
        r#"
        String k = "23 ~j;asn!@#";
        new SecretKeySpec(k.getBytes("UTF-8"), "AES"); //+321
        new SecretKeySpec("0123456789abcdef".getBytes(), "AES"); //+321
        new SecretKeySpec(new byte[] {1, 2, 3}, "AES"); //+321
        new SecretKeySpec(host.getBytes("UTF-8"), "AES"); //-321
        new SecretKeySpec(System.getenv("KEY").getBytes(), "AES"); //-321
        String either;
        if (on) { either = "0123456789abcdef"; } else { either = null; }
        new SecretKeySpec(either.getBytes(), "AES"); //+321
        String read;
        if (id == 5) { read = store.key(); } else { read = "0123456789abcdef"; }
        new SecretKeySpec(read.getBytes(), "AES"); //-321
        byte[] fresh = new byte[16];
        random.nextBytes(fresh);
        new SecretKeySpec(fresh, "AES"); //-321
        "#,
    );
}
