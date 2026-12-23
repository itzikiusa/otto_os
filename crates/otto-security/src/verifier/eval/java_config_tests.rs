//! Unsafe settings, each with a safe twin. Markers as in java_rules_tests.rs.

use super::java_rules_tests::{check, check_body};

#[test]
fn short_keys_are_reported() {
    check(
        r#"
class A {
  static final int SIZE = 1024;
  void h() throws Exception {
    KeyPairGenerator a = KeyPairGenerator.getInstance("RSA");
    a.initialize(1024); //+326
    KeyPairGenerator b = KeyPairGenerator.getInstance("RSA");
    b.initialize(2048); //-326
    KeyPairGenerator c = KeyPairGenerator.getInstance("RSA");
    c.initialize(SIZE); //+326
    KeyGenerator d = KeyGenerator.getInstance("AES");
    d.init(64); //+326
    KeyGenerator e = KeyGenerator.getInstance("AES");
    e.init(256); //-326
    KeyPairGenerator f = KeyPairGenerator.getInstance("EC");
    f.initialize(256); //-326
    KeyGenerator g = KeyGenerator.getInstance("HmacSHA256");
    g.init(64); //-326
    new RSAKeyGenParameterSpec(1024, null); //+326
    new RSAKeyGenParameterSpec(4096, null); //-326
    new ECGenParameterSpec("secp112r1"); //+326
    new ECGenParameterSpec("X9.62 prime192v2"); //+326
    new ECGenParameterSpec("secp256r1"); //-326
  }
}
"#,
    );
}

#[test]
fn old_ciphers_are_reported() {
    check(
        r#"
class A {
  void h(String name) throws Exception {
    Cipher.getInstance("DESede/CBC/PKCS5Padding"); //+327
    Cipher.getInstance("pbewithmd5andtripledes"); //+327
    KeyGenerator.getInstance("RC2"); //+327
    Cipher.getInstance("AES/GCM/NoPadding"); //-327
    Cipher.getInstance("ChaCha20-Poly1305"); //-327
    Cipher.getInstance(name); //-327
  }
}
"#,
    );
}

#[test]
fn a_fixed_iv_is_reported() {
    check(
        r#"
class A {
  private static final byte[] IV = {1, 2, 3};
  void a(Cipher c, Key k) throws Exception {
    c.init(Cipher.ENCRYPT_MODE, k, new IvParameterSpec(IV)); //+329
    c.init(Cipher.DECRYPT_MODE, k, new IvParameterSpec(IV)); //-329
  }
  void b(Cipher c, Key k) throws Exception {
    byte[] iv = new byte[16];
    GCMParameterSpec spec = new GCMParameterSpec(128, iv);
    c.init(Cipher.ENCRYPT_MODE, k, spec); //+329
  }
  void c(Cipher c, Key k) throws Exception {
    byte[] iv = new byte[16];
    new SecureRandom().nextBytes(iv);
    GCMParameterSpec spec = new GCMParameterSpec(128, iv);
    c.init(Cipher.ENCRYPT_MODE, k, spec); //-329
  }
  void d(Cipher c, Key k, byte[] iv) throws Exception {
    c.init(Cipher.ENCRYPT_MODE, k, new IvParameterSpec(iv)); //-329
    c.init(Cipher.ENCRYPT_MODE, k, new IvParameterSpec("0123456789abcdef".getBytes())); //+329
  }
}
"#,
    );
}

#[test]
fn tls_checks_that_accept_anything_are_reported() {
    check(
        r#"
class A {
  static class Open implements X509TrustManager {
    public void checkClientTrusted(X509Certificate[] c, String t) {}
    public void checkServerTrusted(X509Certificate[] c, String t) {
      // nothing
    }
    public X509Certificate[] getAcceptedIssuers() { return null; }
  }
  static class Real implements X509TrustManager {
    public void checkServerTrusted(X509Certificate[] c, String t) throws CertificateException {
      delegate.checkServerTrusted(c, t);
    }
  }
  static class AnyHost implements HostnameVerifier {
    public boolean verify(String h, SSLSession s) { return true; }
  }
  void a(boolean trustAll) throws Exception {
    SSLContext context = SSLContext.getInstance("TLS");
    TrustManager[] open = new TrustManager[] {new Open()};
    context.init(null, open, null); //+295
    context.init(null, new TrustManager[] {new Real()}, null); //-295
    context.init(null, null, null); //-295
    if (trustAll) {
      context.init(null, open, null); //-295
    }
    String enabled = System.getProperty("tls.insecure");
    if (Boolean.parseBoolean(enabled)) {
      context.init(null, open, null); //-295
    }
    if (open.length > 0) {
      context.init(null, open, null); //+295
    }
  }
  void b(HttpsURLConnection c) {
    c.setHostnameVerifier(new AnyHost()); //+295
    c.setHostnameVerifier((h, s) -> true); //+295
    c.setHostnameVerifier((h, s) -> h.equals("a.com")); //-295
    c.setHostnameVerifier(NoopHostnameVerifier.INSTANCE); //+295
    c.setHostnameVerifier(new DefaultHostnameVerifier()); //-295
  }
}
"#,
    );
}

#[test]
fn tokens_parsed_without_a_signature_check_are_reported() {
    check(
        r#"
class A {
  void h(String token, String key) {
    Jwts.parser().setSigningKey(key).parse(token); //+347
    Jwts.parser().setSigningKey(key).parseClaimsJws(token); //-347
    JwtParser p = Jwts.parserBuilder().setSigningKey(key).build();
    p.parse(token); //+347
    Jws<Claims> ok = (Jws<Claims>) p.parse(token); //-347
    dates.parse(token); //-347
  }
}
"#,
    );
}

#[test]
fn regular_expressions_from_the_request_are_reported() {
    check_body(
        r#"
        host.matches("^" + t + "$"); //+1333
        t.matches("[a-z]+"); //-1333
        host.split(t); //+1333
        host.replaceAll(t, ""); //+1333
        host.replaceAll("a", t); //-1333
        Pattern.compile(t); //+1333
        Pattern.compile(Pattern.quote(t) + ".*"); //-1333
        Pattern.compile(t, Pattern.LITERAL); //-1333
        Pattern.matches(t, host); //+1333
        Pattern.matches("[a-z]+", t); //-1333
        RegExUtils.removeAll(host, t); //+1333
        RegExUtils.removeAll(t, "a"); //-1333
        encoder.matches(t); //-1333
        Pattern compiled = open(t);
        RegExUtils.replaceFirst(host, compiled, ""); //-1333
        "#,
    );
}

#[test]
fn archive_entry_names_are_not_trusted_as_paths() {
    let class = |check: &str| {
        format!(
            r#"
class A {{
  void a(ZipFile zip, File dir, Path base) throws Exception {{
    ZipEntry own = new ZipEntry("a.txt");
    new File(dir, own.getName()); //-22
    while (zip.more()) {{
      ZipEntry e = zip.next();
      File out = new File(dir, e.getName()); {check}
      Path p = base.resolve(e.getName());
      Files.copy(zip.open(e), p); {check}
    }}
  }}
"#
        )
    };
    super::java_rules_tests::check(&format!("{}}}\n", class("//+22")));
    super::java_rules_tests::check(&format!(
        "{}  boolean ok(File f, File dir) {{ return f.getCanonicalPath().startsWith(dir.getCanonicalPath() + File.separator); }}\n}}\n",
        class("//-22")
    ));
}

#[test]
fn a_sink_in_a_helper_is_reported_for_its_untrusted_caller() {
    check(
        r#"
class A extends HttpServlet {
  private String saved;
  void a(HttpServletRequest req) throws Exception {
    run(req.getParameter("c"));
    quiet("ls");
    checked(req.getParameter("c"));
    this.saved = req.getParameter("s");
    new File("/a/" + this.saved).delete(); //+22
    new File("/a/" + saved).delete(); //+22
    this.saved = "x";
    new File("/a/" + saved).delete(); //-22
  }
  private void run(String c) throws Exception {
    Runtime.getRuntime().exec("sh " + c); //+78
  }
  private void quiet(String c) throws Exception {
    Runtime.getRuntime().exec("sh " + c); //-78
  }
  private void checked(String c) throws Exception {
    if (!c.matches("[a-z]+")) { throw new IllegalArgumentException(); }
    Runtime.getRuntime().exec("sh " + c); //-78
  }
  @PostMapping("/q")
  void q(@RequestBody Filter filter) {
    entityManager.createQuery("from A where b=" + filter.name); //+89
    entityManager.createQuery("from A where b=:x").setParameter("x", filter.name); //-89
  }
}
"#,
    );
}

#[test]
fn an_uploaded_part_is_not_written_under_its_own_name() {
    check(
        r#"
class A extends HttpServlet {
  void a(HttpServletRequest req) throws Exception {
    Part p = req.getPart("f");
    p.write("/up/" + p.getSubmittedFileName()); //+22
    p.write("/up/fixed"); //-22
  }
}
"#,
    );
}

#[test]
fn values_with_a_fixed_shape_are_safe_in_a_path() {
    check(
        r#"
enum Kind { A, B }
@RestController
class A {
  @GetMapping("/a")
  void a(@RequestParam String t, @RequestParam Kind kind, @RequestParam UUID id, @RequestParam Other other) throws Exception {
    new File("/up", UUID.fromString(t) + ".txt"); //-22
    new File("/up", DigestUtils.md5Hex(t)); //-22
    new File("/up", String.valueOf(t.hashCode())); //-22
    new File("/up", new File(t).getName()); //-22
    new File("/up", new File(t).getPath()); //+22
    new File("/up", t.replaceAll("[^a-zA-Z0-9]", "")); //-22
    new File("/up", t.replaceAll("[^a-zA-Z0-9_-]+", "_") + ".txt"); //-22
    new File("/up", t.replaceAll("[^a-zA-Z0-9]", "/")); //+22
    new File("/up", t.replaceAll("[^a-zA-Z0-9./]", "")); //+22
    new File("/up", t.replaceAll("[a-z]", "")); //+22
    jdbcTemplate.queryForList("select * from t where k='" + kind + "'"); //-89
    jdbcTemplate.queryForList("select * from t where k='" + id + "'"); //-89
    jdbcTemplate.queryForList("select * from t where k='" + other + "'"); //+89
  }
}
"#,
    );
}

#[test]
fn a_normalized_path_checked_against_the_servers_folder_is_safe() {
    check(
        r#"
@RestController
class A {
  private final Path root = Paths.get(System.getenv("UPLOADS"));
  @GetMapping("/a")
  byte[] a(@RequestParam String name, @RequestParam String folder) throws Exception {
    Path p = root.resolve(name).normalize();
    if (!p.startsWith(root)) { throw new IllegalArgumentException(); }
    new UrlResource(p.toUri()); //-22 -918
    return Files.readAllBytes(p); //-22
  }
  @Value("${dir}") private String dir;
  @GetMapping("/d")
  byte[] d(@RequestParam String name) throws Exception {
    Path base = Paths.get(dir).toAbsolutePath().normalize();
    Path p = base.resolve(name).normalize();
    if (!p.startsWith(base)) { throw new IllegalArgumentException(); }
    return Files.readAllBytes(p); //-22
  }
  byte[] e(Path root, HttpServletRequest req) throws Exception {
    Path p = root.resolve(req.getParameter("n")).normalize();
    if (!p.startsWith(root)) { throw new IllegalArgumentException(); }
    return Files.readAllBytes(p); //?22
  }
  @GetMapping("/b")
  byte[] b(@RequestParam String name, @RequestParam String folder) throws Exception {
    Path base = Paths.get(folder);
    Path p = base.resolve(name).normalize();
    if (!p.startsWith(base)) { throw new IllegalArgumentException(); }
    return Files.readAllBytes(p); //+22
  }
  @GetMapping("/c")
  byte[] c(@RequestParam String name) throws Exception {
    Path p = root.resolve(name);
    if (!p.startsWith(root)) { throw new IllegalArgumentException(); }
    new UrlResource(p.toUri()); //+22
    return Files.readAllBytes(p); //+22
  }
}
"#,
    );
}

#[test]
fn helpers_that_open_a_url_or_load_a_class_are_checked() {
    check_body(
        r#"
        IOUtils.toString(new URL(t), "UTF-8"); //+918
        IOUtils.toString(new URL("https://a.com/" + t), "UTF-8"); //-918
        IOUtils.toString(req.getInputStream(), "UTF-8"); //-918
        ImageIO.read(new URL(t)); //+918
        ImageIO.read(req.getInputStream()); //-918
        Jsoup.connect(t).get(); //+918
        Jsoup.parse(t); //-918
        Class.forName(t); //+470
        Class.forName("com.mysql.Driver"); //-470
        "#,
    );
}

#[test]
fn sinks_in_lambdas_and_anonymous_classes_are_reported() {
    check(
        r#"
@RestController
class A {
  @GetMapping("/a")
  String a(@RequestParam String t, @RequestParam List<String> ids, List<String> names) {
    names.forEach(x -> { new File("/a/" + t); }); //+22
    names.forEach(x -> { new File("/a/" + x); }); //-22
    ids.forEach(x -> jdbcTemplate.execute("select " + x)); //+89
    ids.forEach(t -> new File("/a/" + "b")); //-22
    Arrays.stream(t.split(",")).map(x -> new File("/a/" + x)); //+22
    service.find(t).forEach(x -> new File("/a/" + x)); //-22
    executor.submit(new Runnable() {
      public void run() {
        new File("/a/" + t); //+22
      }
    });
    Supplier<String> s = () -> { return "redirect:" + t; }; //-601
    return "home";
  }
}
"#,
    );
}

#[test]
fn a_lookup_returns_what_the_map_holds() {
    check(
        r#"
@RestController
class A {
  private static final Map<String, String> COLUMNS = Map.of("n", "name");
  private final Map<String, String> loaded = load();
  @GetMapping("/a")
  void a(@RequestParam String t, @RequestParam Map<String, String> all) {
    jdbcTemplate.execute("select " + COLUMNS.get(t)); //-89 =89
    jdbcTemplate.execute("select " + COLUMNS.getOrDefault(t, "id")); //-89 =89
    jdbcTemplate.execute("select " + COLUMNS.getOrDefault("n", t)); //+89
    jdbcTemplate.execute("select " + loaded.get(t)); //-89 ?89
    jdbcTemplate.execute("select " + all.get("n")); //+89
  }
}
"#,
    );
}

#[test]
fn stored_data_is_not_the_key_it_was_found_by() {
    check(
        r#"
@RestController
class A {
  @Autowired UserRepository users;
  @Autowired ObjectMapper objectMapper;
  @GetMapping("/a")
  void a(@RequestParam String t) throws Exception {
    User u = users.findByName(t);
    jdbcTemplate.execute("select * from t where id=" + u.getId()); //-89 ?89
    Filter f = objectMapper.readValue(t, Filter.class);
    jdbcTemplate.execute("select * from t where id=" + f.getId()); //+89
    jdbcTemplate.execute("select * from t where id=" + clean.apply(t)); //+89
  }
}
"#,
    );
}

#[test]
fn only_the_url_of_a_rest_call_chooses_the_host() {
    check(
        r#"
@RestController
class A {
  @Autowired RestTemplate rest;
  @Value("x") String base;
  @GetMapping("/a")
  void a(@RequestParam String t) {
    rest.postForObject(base, t, String.class); //-918
    rest.postForObject(t, "body", String.class); //+918
    rest.getForObject("https://a.com/{id}", String.class, t); //-918
    rest.getForObject("https://{h}/x", String.class, t); //+918
    UriComponentsBuilder b = UriComponentsBuilder.fromHttpUrl("https://a.com/x").queryParam("q", t);
    rest.getForObject(b.toUriString(), String.class); //-918
    rest.getForObject(UriComponentsBuilder.fromHttpUrl(base).path(t).build().toUriString(), String.class); //-918
    rest.getForObject(UriComponentsBuilder.fromHttpUrl(t).path("/a").build().toUriString(), String.class); //+918
    b.host(t);
    rest.getForObject(b.toUriString(), String.class); //+918
    rest.getForObject(UriComponentsBuilder.newInstance().scheme("https").host(t).toUriString(), String.class); //+918
  }
}
"#,
    );
}

#[test]
fn a_checked_object_reader_stays_checked_in_a_lambda() {
    check(
        r#"
class A {
  private Kryo safeKryo() { Kryo k = new Kryo(); k.setRegistrationRequired(true); return k; }
  private Kryo openKryo() { Kryo k = new Kryo(); return k; }
  void a(Socket s) throws Exception {
    KryoPool safe = new KryoPool.Builder(this::safeKryo).build();
    KryoPool open = new KryoPool.Builder(this::openKryo).build();
    Input in = new Input(s.getInputStream());
    safe.run(kryo -> kryo.readClassAndObject(in)); //-502
    open.run(kryo -> kryo.readClassAndObject(in)); //+502
  }
  void b(Socket s) throws Exception {
    PolymorphicTypeValidator ptv = BasicPolymorphicTypeValidator.builder().allowIfSubType("com.a.").build();
    PolymorphicTypeValidator any = LaissezFaireSubTypeValidator.instance;
    PolymorphicTypeValidator all = BasicPolymorphicTypeValidator.builder().allowIfBaseType(Object.class).build();
    ObjectMapper m1 = JsonMapper.builder().polymorphicTypeValidator(ptv).build();
    m1.enableDefaultTyping(); //-502
    ObjectMapper m2 = JsonMapper.builder().polymorphicTypeValidator(any).build();
    m2.enableDefaultTyping(); //+502
    ObjectMapper m3 = JsonMapper.builder().polymorphicTypeValidator(all).build();
    m3.enableDefaultTyping(); //+502
    ObjectMapper m4 = new ObjectMapper();
    m4.enableDefaultTyping(); //+502
  }
}
"#,
    );
}

#[test]
fn mail_over_tls_has_to_check_the_host() {
    check(
        r#"
import org.apache.commons.mail.HtmlEmail;
class A {
  void a(HtmlEmail email, String port) throws Exception {
    if ("465".equals(port)) {
      email.setSSLOnConnect(true); //+297
    } else {
      email.setStartTLSRequired(true); //-297
    }
  }
  void b(HtmlEmail email) throws Exception {
    email.setSSLOnConnect(false); //-297
  }
}
"#,
    );
    check(
        r#"
import org.apache.commons.mail.HtmlEmail;
class A {
  void a(HtmlEmail email) throws Exception {
    email.setSSLOnConnect(true); //-297
    email.setSSLCheckServerIdentity(true);
  }
}
"#,
    );
    let session = |package: &str, more: &str, mark: &str| {
        check(&format!(
            r#"
import {package}.mail.Session;
class A {{
  Session a() {{
    Properties props = new Properties();
    props.put("mail.smtp.starttls.enable", "true"); //{mark}297
    {more}
    return Session.getInstance(props);
  }}
}}
"#
        ));
    };
    let checked = r#"props.put("mail.smtp.ssl.checkserveridentity", "true");"#;
    session("javax", "", "+");
    session("javax", checked, "-");
    session("jakarta", "", "-");
}

#[test]
fn a_filter_with_an_escaped_name_is_no_injection() {
    check_body(
        r#"
DirContext ctx = open();
String safe = FilterEncoder.encodeFilterValue(t);
ctx.search("dc=a", "(uid=" + safe + ")", null); //-90
ctx.search("dc=a", "(uid=" + t + ")", null); //+90
"#,
    );
}

#[test]
fn patterns_from_files_of_the_program_are_trusted() {
    check(
        r#"
class A {
  void a(InputStream in) {
    Scanner lines = new Scanner(in);
    Pattern.compile(lines.nextLine()); //-1333
  }
}
"#,
    );
    check(
        r#"
class A {
  void a(Socket client) throws IOException {
    Scanner lines = new Scanner(client.getInputStream());
    Pattern.compile(lines.nextLine()); //+1333
  }
}
"#,
    );
}
