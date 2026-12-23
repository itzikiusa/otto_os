//! Passwords in the source and untrusted format strings, each with a safe twin. The markers are
//! explained in `java_rules_tests`.

use super::java_rules_tests::{check, check_body};
use crate::verifier::{analyze_java_source, build_project_index, might_contain_target_sink};

/// The lines of `source` with a finding for `cwe`, read next to the other `files` of a project.
fn lines_in_project(source: &str, files: &[(&str, &str)], cwe: &str) -> Vec<u64> {
    let dir = tempfile::tempdir().expect("temp dir");
    for (name, text) in files {
        std::fs::write(dir.path().join(name), text).expect("write source");
    }
    let index = build_project_index(dir.path(), None, None);
    let methods = analyze_java_source(source, &index, None).expect("valid java");
    let mut lines: Vec<u64> = methods
        .iter()
        .flat_map(|(_, a)| &a.detected_sinks)
        .filter(|s| s.cwe == cwe)
        .map(|s| s.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

/// The lines that end with `//+`.
fn marked(source: &str) -> Vec<u64> {
    (1u64..)
        .zip(source.lines())
        .filter(|(_, text)| text.ends_with("//+"))
        .map(|(line, _)| line)
        .collect()
}

#[test]
fn a_key_store_password_in_the_source_is_reported() {
    check(
        r#"package app;
class Certs {
  private static final String PASSWORD = "s3cret-Store";
  private static final String EMPTY = "";
  private static final String MARKER = "change-me";
  private String injected = "s3cret-Default";
  void a(InputStream in, OutputStream out, String given, Key key, Certificate[] chain) throws Exception {
    KeyStore store = KeyStore.getInstance("PKCS12");
    store.load(in, PASSWORD.toCharArray()); //+798
    store.load(in, "s3cret-Store".toCharArray()); //+798
    store.load(in, given.toCharArray()); //-798
    store.load(in, null); //-798
    store.load(in, EMPTY.toCharArray()); //-798
    store.load(in, MARKER.toCharArray()); //-798
    store.load(in, injected.toCharArray()); //-798
    store.load(in, System.getenv("STORE_PASSWORD").toCharArray()); //-798
    store.load(null, PASSWORD.toCharArray()); //-798
    store.load(in, Settings.STORE.toCharArray()); //+798
    store.store(out, PASSWORD.toCharArray()); //+798
    store.store(out, given.toCharArray()); //-798
    store.getKey("a", PASSWORD.toCharArray()); //+798
    store.getKey("a", given.toCharArray()); //-798
    store.setKeyEntry("a", key, PASSWORD.toCharArray(), chain); //+798
    store.setKeyEntry("a", key, given.toCharArray(), chain); //-798
    KeyManagerFactory keys = KeyManagerFactory.getInstance("PKIX");
    keys.init(store, PASSWORD.toCharArray()); //+798
    keys.init(store, given.toCharArray()); //-798
  }
}
class Settings { static final String STORE = "s3cret-Store"; }
"#,
    );
}

#[test]
fn a_password_in_a_local_variable_is_reported() {
    check(
        r#"package app;
class Codes {
  void a(InputStream in) throws Exception {
    var password = "s3cret-Totp".toCharArray();
    var store = KeyStore.getInstance("JKS");
    store.load(in, password); //+798
    String named = "s3cret-Named";
    store.load(in, named.toCharArray()); //+798
    String read = "s3cret-Read";
    read = System.getenv("STORE_PASSWORD");
    store.load(in, read.toCharArray()); //-798
  }
}
"#,
    );
}

#[test]
fn passwords_of_public_or_temporary_stores_are_fine() {
    let source = |path: &str, mark: &str| {
        format!(
            r#"package app;
class Certs {{
  void a(String home, InputStream in) throws Exception {{
    File file = new File(home, "{path}");
    KeyStore store = KeyStore.getInstance("JKS");
    store.load(in, "changeit".toCharArray()); //{mark}798
  }}
}}
"#
        )
    };
    check(&source("lib/security/cacerts", "-"));
    check(&source("conf/server.jks", "+"));
    // Only kept in memory, and public certificates.
    check(
        r#"package app;
class Memory {
  private static final String PASSWORD = "s3cret-Memory";
  void a(InputStream in, Key key, Certificate[] chain) throws Exception {
    KeyStore store = KeyStore.getInstance("PKCS12");
    store.load(null, null);
    store.setKeyEntry("a", key, PASSWORD.toCharArray(), chain); //-798
    KeyManagerFactory keys = KeyManagerFactory.getInstance("PKIX");
    keys.init(store, PASSWORD.toCharArray()); //-798
    KeyStore trustStore = KeyStore.getInstance("PKCS12");
    trustStore.load(in, PASSWORD.toCharArray()); //-798
  }
}
"#,
    );
}

#[test]
fn a_database_password_in_the_source_is_reported() {
    check(
        r#"package app;
class Db {
  void a(String url, String user, String password, Config config) throws Exception {
    DriverManager.getConnection("jdbc:mysql://db/app", "app", "s3cret-Db"); //+798
    DriverManager.getConnection(url, user, "s3cret-Db"); //+798
    DriverManager.getConnection(url, user, password); //-798
    DriverManager.getConnection("jdbc:h2:mem:app", "sa", "s3cret-Db"); //-798
    DriverManager.getConnection(url, "sa", ""); //-798
    HikariConfig pool = new HikariConfig();
    pool.setPassword("s3cret-Db"); //+798
    pool.setPassword(config.get("db.password")); //-798
    pool.setPassword("${db.password}"); //-798
    BasicDataSource source = new BasicDataSource();
    source.setPassword("s3cret-Db"); //+798
    source.setPassword(password); //-798
    UserView view = new UserView();
    view.setPassword("[PROTECTED]"); //-798
    view.setPassword("s3cret-Db"); //-798
  }
}
"#,
    );
}

#[test]
fn a_login_or_key_password_in_the_source_is_reported() {
    check(
        r#"package app;
class Login {
  void a(String user, String password, byte[] salt, PasswordEncoder encoder, String hash) throws Exception {
    new PasswordAuthentication("mailer", "s3cret-Mail".toCharArray()); //+798
    new PasswordAuthentication(user, password.toCharArray()); //-798
    new UsernamePasswordCredentials("bot", "s3cret-Bot"); //+798
    new UsernamePasswordCredentials("bot", password); //-798
    new PBEKeySpec("s3cret-Phrase".toCharArray(), salt, 65536, 256); //+798
    new PBEKeySpec(password.toCharArray(), salt, 65536, 256); //-798
    encoder.encode("s3cret-Admin"); //+798
    encoder.encode(password); //-798
    encoder.encode(""); //-798
    encoder.matches("s3cret-Master", hash); //+798
    encoder.matches(password, hash); //-798
  }
  public static void main(String[] args) {
    BCryptPasswordEncoder encoder = new BCryptPasswordEncoder();
    System.out.println(encoder.encode("s3cret-Admin")); //-798
  }
}
"#,
    );
}

#[test]
fn passwords_in_tests_and_samples_are_fine() {
    let source = |head: &str, mark: &str| {
        format!(
            r#"{head}
class Login {{
  void a(String user) {{
    new UsernamePasswordCredentials(user, "s3cret-Bot"); //{mark}798
  }}
}}
"#
        )
    };
    check(&source("package app.login;", "+"));
    check(&source("package app.examples;", "-"));
    check(&source(
        "package app;\nimport org.junit.jupiter.api.Test;",
        "-",
    ));
}

#[test]
fn every_way_to_format_text_is_checked() {
    check_body(
        r#"
        String a = t.formatted("x"); //+134
        String b = "%s".formatted(t); //-134
        String c = (t + "%s").formatted("x"); //+134
        String d = MessageFormat.format(t, "x"); //+134
        String e = MessageFormat.format("{0}", t); //-134
        String f = java.text.MessageFormat.format(t + "{0}", "x"); //+134
        String g = host.formatted("x"); //-134
        String h = String.format(service.find(t), "x"); //-134
        String i = String.format(Messages.get(t), "x"); //-134
        log.info("{}", t); //-134
        log.info(t); //-134
        "#,
    );
}

#[test]
fn a_helper_that_formats_is_reported_where_it_is_called() {
    check(
        r#"class Texts {
  static String text(String key, String pattern, Object... values) {
    return String.format(pattern, values); //-134
  }
  static String text(String key, String pattern) { return text(key, pattern, "x"); }
  static String plain(String pattern, Object... values) {
    return values.length == 0 ? pattern : String.format(pattern, values); //-134
  }
  static String joined(String prefix, Object value) { return prefix + String.format("%s", value); }
  void a(HttpServletRequest req) {
    String t = req.getParameter("t");
    text("k", t + "%s", "x"); //+134
    text("k", "%s", t); //-134
    text(t, "%s", "x"); //-134
    text("k", t); //+134
    Texts.text("k", t, 1, 2); //+134
    plain(t, "x"); //+134
    plain(t); //-134
    plain("%s", t); //-134
    joined(t, t); //-134
  }
}
"#,
    );
}

#[test]
fn helpers_of_other_files_are_followed() {
    let source = r#"package p;
class A extends Base {
  void a(HttpServletRequest req, Say say) {
    String t = req.getParameter("t");
    fill(t + "%s", 1); //+
    fill("%s", t);
    say.out(t); //+
    say.log(t);
  }
}
"#;
    let files = [
        (
            "Base.java",
            "package p;\npublic class Base {\n  protected String fill(String text, Object... values) { return String.format(text, values); }\n}\n",
        ),
        (
            "Say.java",
            "package p;\npublic interface Say {\n  void out(String text);\n  void log(String text);\n}\n",
        ),
        (
            "Loud.java",
            "package p;\npublic class Loud implements Say {\n  public void out(String text) { System.out.printf(text); }\n  public void log(String text) { System.out.printf(\"%s\", text); }\n}\n",
        ),
    ];
    assert_eq!(lines_in_project(source, &files, "CWE-134"), marked(source));
}

#[test]
fn the_arms_of_a_switch_that_gives_a_value_are_checked() {
    check(
        r#"class A {
  String a(HttpServletRequest req, int kind) {
    String t = req.getParameter("t");
    return switch (kind) {
      case 1 -> String.format(t, "x"); //+134
      case 2 -> String.format("%s", t); //-134
      default -> {
        yield t.formatted("x"); //+134
      }
    };
  }
}
"#,
    );
}

#[test]
fn network_messages_are_untrusted_formats() {
    check(
        r#"import io.netty.channel.ChannelHandlerContext;
class Handler extends ChannelInboundHandlerAdapter {
  private final Map<String, String> names = new ConcurrentHashMap<>();
  private String prefix;
  private String fixed;
  public void channelRead(ChannelHandlerContext ctx, Object msg) {
    String text = (String) msg;
    String[] parts = text.split(";");
    prefix = parts[0];
    fixed = "b";
    names.put("a", parts[1]);
    String.format(text, 1); //+134
    String.format("%s", text); //-134
    String.format(ctx.name(), 1); //-134
    String code = parts[2];
    if (!code.matches("[a-z]+")) { return; }
    String.format(code, 1); //-134
    reply(parts[0]);
  }
  void reply(String name) {
    String.format(name + "%s", 1); //+134
  }
  void later(int id) {
    String.format(prefix + "OK%s", id); //+134
    String.format(names.get("a") + "%s", id); //+134
    String.format(fixed + "%s", id); //-134
    String.format("%s", prefix); //-134
  }
}
"#,
    );
    // The same names without a network library.
    check(
        r#"class Handler {
  public void channelRead(Context ctx, Object msg) {
    String.format((String) msg, 1); //-134
  }
}
"#,
    );
}

#[test]
fn a_message_kept_in_another_class_is_followed() {
    let source = r#"package p;
import io.netty.channel.Channel;
public class Encoder extends Base {
  protected Object encode(Channel channel, int kind) {
    String prefix = "SA";
    String version = "1";
    if (channel != null) {
      Decoder decoder = find(channel, Decoder.class);
      prefix = decoder.getPrefix().substring(0, 3);
      version = decoder.getVersion();
    }
    return build(prefix, version, kind);
  }
  private Object build(String prefix, String version, int kind) {
    return switch (kind) {
      case 1 -> fill(prefix + "CMD;%s", "x"); //+
      case 2 -> fill(version + "CMD;%s", "x");
      default -> fill("CMD;%s", prefix);
    };
  }
}
"#;
    let files = [
        (
            "Base.java",
            "package p;\npublic class Base {\n  protected String fill(String text, String... keys) {\n    Object[] values = new String[keys.length];\n    for (int i = 0; i < keys.length; i++) { values[i] = keys[i]; }\n    return String.format(text, values);\n  }\n}\n",
        ),
        (
            "Decoder.java",
            "package p;\nimport io.netty.channel.Channel;\npublic class Decoder {\n  private String prefix;\n  private String version = \"1\";\n  public String getPrefix() { return prefix; }\n  public String getVersion() { return version; }\n  protected Object decode(Channel channel, SocketAddress remote, Object msg) {\n    ByteBuf buf = (ByteBuf) msg;\n    String[] values = buf.toString(StandardCharsets.US_ASCII).split(\";\", -1);\n    prefix = values[0];\n    return null;\n  }\n}\n",
        ),
    ];
    assert_eq!(lines_in_project(source, &files, "CWE-134"), marked(source));
}

#[test]
fn datagrams_and_socket_lines_are_untrusted_formats() {
    check(
        r#"class Listener {
  void packets(DatagramSocket socket, DatagramPacket packet, int id) throws Exception {
    socket.receive(packet);
    String text = new String(packet.getData(), 0, packet.getLength());
    String.format(text, id); //+134
    String.format("%s", text); //-134
  }
  void lines(BufferedReader in, int id) throws Exception {
    String line = in.readLine();
    String.format(line, id); //+134
    String.format("%s", line); //-134
  }
}
"#,
    );
}

#[test]
fn files_with_passwords_or_message_formats_are_read() {
    for source in [
        "KeyStore.getInstance(type)",
        "new PBEKeySpec(chars)",
        "DriverManager.getConnection(url, user, password)",
        "HikariConfig c; c.setPassword(x)",
        "import io.netty.channel.Channel; formatCommand(prefix)",
        "HttpServletRequest r; text.formatted(1)",
    ] {
        assert!(might_contain_target_sink(source), "{source}");
    }
    for source in ["view.setPassword(x)", "String.format(text)"] {
        assert!(!might_contain_target_sink(source), "{source}");
    }
}
