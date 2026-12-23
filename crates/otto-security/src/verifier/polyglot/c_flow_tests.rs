//! C / C++ input, string-building and helper-function tests.

use super::{analyze_poly_source, PolyLang};

/// 1-based lines with a detected sink for `cwe`, over every function in `src`.
fn hits(lang: PolyLang, src: &str, cwe: &str) -> Vec<u64> {
    let mut lines: Vec<u64> = analyze_poly_source(lang, src, None, true)
        .expect("parse poly")
        .iter()
        .flat_map(|(_, a)| &a.detected_sinks)
        .filter(|s| s.cwe == cwe)
        .map(|s| s.line)
        .collect();
    lines.sort_unstable();
    lines.dedup();
    lines
}

fn c(src: &str, cwe: &str) -> Vec<u64> {
    hits(PolyLang::C, src, cwe)
}

fn cpp(src: &str, cwe: &str) -> Vec<u64> {
    hits(PolyLang::Cpp, src, cwe)
}

#[test]
fn input_read_into_a_buffer_is_tainted() {
    let src = r#"
void a(PGconn *conn) { char q[100]; gets(q); PQexec(conn, q); }
void b(PGconn *conn) { char q[100]; fgets(q, 100, stdin); PQexec(conn, q); }
void c(PGconn *conn, int s) { char q[100]; recv(s, q, 100, 0); PQexec(conn, q); }
void d(PGconn *conn, FILE *f) { char q[100]; fread(q, 1, 100, f); PQexec(conn, q); }
void e(PGconn *conn) { char q[100]; scanf("%99s", q); PQexec(conn, q); }
void f(PGconn *conn) { char *q = malloc(100); read(0, q, 100); PQexec(conn, q); }
void g(PGconn *conn) { char q[100]; gets(q); PQexec(conn, "SELECT 1"); }
void h(PGconn *conn) { char q[100]; int n; scanf("%d", &n); sprintf(q, "SELECT %d", n); PQexec(conn, q); }
"#;
    assert_eq!(c(src, "CWE-89"), [2, 3, 4, 5, 6, 7]);
}

#[test]
fn program_arguments_reach_queries_and_commands() {
    let src = r#"
int main(int argc, char **argv) {
    char q[1000] = {0};
    snprintf(q, 1000, "SELECT id FROM users WHERE name = '%s'", argv[1]);
    mysql_query(0, q);
    char n[1000] = {0};
    snprintf(n, 1000, "SELECT id FROM users WHERE id = %i", atoi(argv[1]));
    mysql_query(0, n);
    char cmd[1000];
    sprintf(cmd, "ls -l %s", argv[1]);
    system(cmd);
    sprintf(cmd, "ls -l %p", argv[1]);
    system(cmd);
}
"#;
    assert_eq!(c(src, "CWE-89"), [5]);
    assert_eq!(c(src, "CWE-78"), [11]);
}

#[test]
fn a_file_the_operator_names_is_not_traversal_but_one_below_a_folder_is() {
    let src = r#"
int main(int argc, char *argv[]) {
    char path[4096];
    FILE *f = fopen(argv[1], "r");
    char *cfg = getenv("APP_CONFIG");
    if (cfg == NULL) { cfg = "/etc/app.conf"; }
    fopen(cfg, "r");
    snprintf(path, sizeof(path), "/srv/files/%s", argv[1]);
    fopen(path, "r");
    char dir[4096] = "/home/";
    strncat(dir + strlen(dir), argv[2], 100);
    fopen(dir, "w");
    snprintf(path, sizeof(path), "%s/notes.txt", getenv("HOME"));
    fopen(path, "r");
}
"#;
    assert_eq!(c(src, "CWE-22"), [9, 12]);
}

#[test]
fn a_program_named_by_the_environment_is_fine_but_an_argument_is_not() {
    let src = r#"
void a(char *file) { char cmd[100]; sprintf(cmd, "%s %s", getenv("CC"), file); system(cmd); }
void b(char *file) { char cmd[100]; sprintf(cmd, "cc %s", getenv("CFLAGS")); system(cmd); }
void c(void) { system(getenv("PAGER")); }
void d(void) { char cmd[100]; gets(cmd); system(cmd); }
"#;
    assert_eq!(c(src, "CWE-78"), [3, 5]);
    let cc = r#"
void a(void) { std::string p(getenv("DIR")); std::string c = "mv " + p; system(c.c_str()); }
void b(void) { std::string p(getenv("DIR")); system(("mv " + p).c_str()); }
void c(void) { std::string p(getenv("CC")); std::string c = p + " -v"; system(c.c_str()); }
void d(void) { std::string p; std::cin >> p; system(("mv " + p).data()); }
void e(void) { int p; std::cin >> p; system(("kill " + std::to_string(p)).data()); }
"#;
    assert_eq!(cpp(cc, "CWE-78"), [2, 3, 5]);
}

#[test]
fn exec_without_a_shell_does_not_parse_its_arguments() {
    let src = r#"
int main(int argc, char **argv) {
    char cmd[100] = "mv ", name[100];
    fgets(name, 100, stdin);
    strncat(cmd, name, 50);
    execl("/bin/sh", "sh", "-c", cmd);
    execl("/bin/sh", "sh", "-c", "exec mv \"$1\" /tmp", "sh", name);
    execl("/bin/mv", "mv", name, "/tmp", NULL);
    execl(name, "x", NULL);
    execvp(argv[1], &argv[1]);
}
"#;
    assert_eq!(c(src, "CWE-78"), [6, 9]);
}

#[test]
fn helper_functions_carry_their_arguments_and_results() {
    let src = r#"
void join(char *out, char *flags, char *name) {
    strncat(flags, name, 100);
    strncat(out, flags, 100);
}
void run(char *cmd) {
    system(cmd);
}
char *ask(char *buf) {
    fgets(buf, 100, stdin);
    return buf;
}
void bad(void) {
    char cmd[100] = "mv ", flags[100] = "-R", name[100];
    fgets(name, 100, stdin);
    join(cmd, flags, name);
    system(cmd);
}
void good(void) {
    char cmd[100] = "ls ", flags[100] = "-l", name[100] = ".";
    join(cmd, flags, name);
    system(cmd);
    run("ls");
}
void bad2(void) {
    char buf[100];
    char *line = ask(buf);
    run(line);
}
"#;
    assert_eq!(c(src, "CWE-78"), [7, 17]);
}

#[test]
fn a_macro_name_does_not_hide_the_sink() {
    let src = r#"
#define BASE "/srv/"
#define FOPEN fopen
void a() {
    char *data;
    char buf[FILENAME_MAX] = BASE;
    data = buf;
    if (ready())
    {
        size_t n = strlen(data);
        if (FILENAME_MAX - n > 1)
        {
            if (fgets(data + n, (int)(FILENAME_MAX - n), stdin) != NULL) { data[n] = '\0'; }
            else { data[n] = '\0'; }
        }
    }
    FILE *f = NULL;
    f = FOPEN(data, "wb+");
}
void b() { char buf[90] = BASE; FOPEN(buf, "r"); }
"#;
    assert_eq!(c(src, "CWE-22"), [18]);
    assert_eq!(cpp(src, "CWE-22"), [18]);
}

#[test]
fn declared_key_data_is_not_a_cipher_call() {
    let src = r#"
void a(unsigned char *p) {
    DES_cblock key = {1, 2, 3};
    DES_cblock wrapped = {{0x01, 0x23}};
    DES_cblock keys[2] = {{1, 2}, {3, 4}};
    DES_key_schedule ks;
    DES_set_key(&key, &ks);
}
"#;
    assert_eq!(c(src, "CWE-327"), [7]);
    assert_eq!(cpp(src, "CWE-327"), [7]);
}

#[test]
fn short_public_keys() {
    let src = r#"
void a(EVP_PKEY_CTX *ctx, RSA *rsa, int bits) {
    EVP_PKEY_CTX_set_rsa_keygen_bits(ctx, 1024);
    EVP_PKEY_CTX_set_rsa_keygen_bits(ctx, 3072);
    EVP_PKEY_CTX_set_rsa_keygen_bits(ctx, bits);
    EVP_PKEY_CTX_set_dh_paramgen_prime_len(ctx, 1024);
    RSA_generate_key_ex(rsa, 512, e, NULL);
    RSA_generate_key_ex(rsa, 2048, e, NULL);
    EVP_PKEY_CTX_set_ec_paramgen_curve_nid(ctx, 415);
}
"#;
    assert_eq!(c(src, "CWE-326"), [3, 6, 7]);
    assert_eq!(cpp(src, "CWE-326"), [3, 6, 7]);
}

#[test]
fn a_flag_another_function_sets_is_not_constant() {
    let src = r#"
#define GETENV getenv
static int enabled = 0;
static char *more(char *data) {
    if (enabled) {
        size_t n = strlen(data);
        char *env = GETENV("ADD");
        if (env != NULL) { strncat(data + n, env, 100 - n - 1); }
    }
    return data;
}
void a() {
    char *data;
    char buf[100] = "dir ";
    data = buf;
    enabled = 1;
    data = more(data);
    system(data);
}
void b() {
    char *data;
    char buf[100] = "dir ";
    data = buf;
    system(data);
}
"#;
    assert_eq!(c(src, "CWE-78"), [18]);
    assert_eq!(cpp(src, "CWE-78"), [18]);
}

#[test]
fn text_in_any_script_is_read() {
    let src = "// を × Φ(\nvoid run(char *c) { /* ‖(を(x) */ system(c); }\nint main(int n, char **a) { char b[9]; gets(b); run(b); }\n";
    assert_eq!(c(src, "CWE-78"), [2]);
}

#[test]
fn a_global_filled_by_the_caller_is_seen_by_the_callee() {
    let src = r#"
char *who;
void query(void) { char q[100]; snprintf(q, 100, "SELECT '%s'", who); mysql_query(0, q); }
void keep(char *name) { who = name; query(); }
int main(int argc, char **argv) { keep(argv[1]); }
"#;
    assert_eq!(c(src, "CWE-89"), [3]);
    assert!(c(&src.replace("keep(argv[1])", "keep(\"root\")"), "CWE-89").is_empty());
}

#[test]
fn names_for_library_functions_and_strings_are_followed() {
    let src = r#"
#define RUN system
#define PREFIX "ls "
int main(int argc, char **argv) {
    char cmd[100] = PREFIX;
    char *p = cmd;
    strncat(p + strlen(p), argv[1], 50);
    RUN(p);
}
"#;
    assert_eq!(c(src, "CWE-78"), [8]);
    assert!(c(&src.replace("argv[1]", "\"-l\""), "CWE-78").is_empty());
}

#[test]
fn a_cgi_program_that_prints_the_request_is_xss() {
    let src = r#"
void page(char *q) {
    printf("<p>Results for %s\n", q);
    puts(q);
    char *safe = escape_html(q);
    puts(safe);
    printf("<p>%d</p>", atoi(q));
}
int main(void) { page(getenv("QUERY_STRING")); }
"#;
    assert_eq!(c(src, "CWE-79"), [3, 4]);
    // An ordinary command-line program writes to a terminal.
    let cli = r#"int main(int argc, char **argv) { char b[9]; fgets(b, 9, stdin); puts(b); puts(argv[1]); }"#;
    assert!(c(cli, "CWE-79").is_empty());
    let text = src.replace(
        "int main(void) {",
        "int main(void) { puts(\"Content-Type: text/plain\\n\");",
    );
    assert!(c(&text, "CWE-79").is_empty());
}

#[test]
fn path_checks_in_c_stop_traversal() {
    let src = r#"
int main(int argc, char **argv) {
    char path[4096];
    char *name = argv[1];
    if (strstr(name, "..") || strchr(name, '/')) { return 1; }
    snprintf(path, sizeof(path), "/srv/files/%s", name);
    fopen(path, "r");
    return 0;
}
int half(int argc, char **argv) {
    char path[4096], name[100];
    fgets(name, 100, stdin);
    if (strchr(name, '\n')) { return 1; }
    snprintf(path, sizeof(path), "/srv/files/%s", name);
    fopen(path, "r");
    return 0;
}
int real(void) {
    char path[4096], name[100];
    const char *base = "/srv/files/";
    fgets(name, 100, stdin);
    snprintf(path, sizeof(path), "%s%s", base, name);
    char *full = realpath(path, NULL);
    if (strncmp(base, full, strlen(base)) != 0) { return 1; }
    fopen(full, "r");
    return 0;
}
int unresolved(void) {
    char path[4096], name[100];
    const char *base = "/srv/files/";
    fgets(name, 100, stdin);
    snprintf(path, sizeof(path), "%s%s", base, name);
    if (strncmp(base, path, strlen(base)) != 0) { return 1; }
    fopen(path, "r");
    return 0;
}
"#;
    assert_eq!(c(src, "CWE-22"), [15, 34]);
}

#[test]
fn input_used_as_a_format_string_is_reported() {
    let src = r#"
int main(int argc, char **argv) {
    char b[100];
    printf(argv[1]);
    printf("%s", argv[1]);
    fgets(b, 100, stdin);
    fprintf(stderr, b);
    fprintf(stderr, "%s", b);
    syslog(LOG_INFO, b);
    snprintf(b, 100, "%d", argc);
    printf(b);
}
"#;
    assert_eq!(c(src, "CWE-134"), [4, 7, 9]);
}

#[test]
fn unbounded_copies_matter_only_for_fixed_buffers() {
    let src = r#"
void a(void) { char in[1000], out[10]; fgets(in, 1000, stdin); strcpy(out, in); }
void b(void) { char in[1000]; fgets(in, 1000, stdin); char *out = malloc(strlen(in) + 1); strcpy(out, in); }
void c(void) { char in[1000], out[10]; fgets(in, 1000, stdin); if (strlen(in) < 10) strcpy(out, in); }
"#;
    assert_eq!(c(src, "CWE-120"), [2]);
}

#[test]
fn xerces_parsers_expand_entities_until_told_not_to() {
    let src = r#"
void a(InputSource &d) { XercesDOMParser *p = new XercesDOMParser(); p->parse(d); }
void b(InputSource &d) { XercesDOMParser *p = new XercesDOMParser(); p->setDisableDefaultEntityResolution(true); p->parse(d); }
void c(InputSource &d) { SAXParser p; p.parse(d); }
void e(InputSource &d) { SAXParser p; bool on = true; p.setDisableDefaultEntityResolution(on); p.parse(d); }
void f(InputSource &d, bool c) {
    XercesDOMParser *p = new XercesDOMParser();
    if (c) { p->setDisableDefaultEntityResolution(true); }
    p->parse(d);
    p->setDisableDefaultEntityResolution(true);
    p->parse(d);
}
void g(InputSource &d) {
    SAX2XMLReader *p = XMLReaderFactory::createXMLReader();
    p->parse(d);
    p->setFeature(XMLUni::fgXercesDisableDefaultEntityResolution, true);
    p->parse(d);
}
void h(DOMImplementationLS *i, InputSource &d) {
    DOMLSParser *p = i->createLSParser();
    DOMConfiguration *cfg = p->getDomConfig();
    p->parse(d);
    cfg->setParameter(XMLUni::fgXercesDisableDefaultEntityResolution, true);
    p->parse(d);
}
void i(InputSource &d) {
    XercesDOMParser *p = new XercesDOMParser();
    XercesDOMParser &q = *p;
    p->setDisableDefaultEntityResolution(true);
    q.parse(d);
}
void parse_with(XercesDOMParser *p, InputSource &d) {
    p->parse(d);
}
void j(InputSource &d) { XercesDOMParser *p = new XercesDOMParser(); parse_with(p, d); }
void k(XercesDOMParser *p, InputSource &d) { p->parse(d); }
void l() { XercesDOMParser *p = new XercesDOMParser(); p->parse("conf/app.xml"); }
"#;
    assert_eq!(cpp(src, "CWE-611"), [2, 4, 9, 15, 22, 33]);
}

#[test]
fn a_shared_xerces_parser_is_judged_by_the_whole_file() {
    let src = r#"
SAX2XMLReader *open_one = XMLReaderFactory::createXMLReader();
SAX2XMLReader *safe_one = XMLReaderFactory::createXMLReader();
void init() { safe_one->setFeature(XMLUni::fgXercesDisableDefaultEntityResolution, true); }
void a(InputSource &d) { open_one->parse(d); }
void b(InputSource &d) { init(); safe_one->parse(d); }
void c(InputSource &d) { safe_one->parse(d); }
"#;
    assert_eq!(cpp(src, "CWE-611"), [5]);
}

#[test]
fn libxml2_flags_held_in_a_variable_count() {
    let src = r#"
void a(const char *f) { int flags = XML_PARSE_NOENT; xmlReadFile(f, NULL, flags); }
void b(const char *f) { int flags = XML_PARSE_NONET; xmlReadFile(f, NULL, flags); }
void c(const char *f) { int flags = XML_PARSE_NONET; xmlReadFile(f, NULL, flags | XML_PARSE_DTDLOAD); }
"#;
    assert_eq!(c(src, "CWE-611"), [2, 4]);
}

#[test]
fn cpp_streams_and_query_helpers_take_input() {
    let src = r#"
int main(int argc, char **argv) {
    pqxx::work w(conn);
    w.exec1(argv[1]);
    w.exec(w.quote(argv[1]));
    std::string name;
    std::getline(std::cin, name);
    std::ifstream in("/srv/files/" + name);
    std::ifstream own(argv[1]);
}
"#;
    assert_eq!(cpp(src, "CWE-89"), [4]);
    assert_eq!(cpp(src, "CWE-22"), [8]);
}
