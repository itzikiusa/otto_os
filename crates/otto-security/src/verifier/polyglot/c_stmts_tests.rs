//! C statements with several ways through, other names for a variable, Windows calls.

use super::{analyze_poly_source, PolyLang};

fn lines(lang: PolyLang, src: &str, cwe: &str) -> Vec<u64> {
    let mut lines: Vec<u64> = analyze_poly_source(lang, src, None, true)
        .unwrap_or_default()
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
    lines(PolyLang::C, src, cwe)
}

#[test]
fn input_passes_switches_labels_and_ifdefs() {
    let src = r#"void a(int k) {
  char b[80] = "ls ";
  switch (k) { case 1: fgets(b + 3, 70, stdin); break; default: break; }
  system(b);
}
void b(int k) {
  char b[80] = "ls ";
  switch (6) { case 5: fgets(b + 3, 70, stdin); break; case 6: strcat(b, "x"); break; }
  system(b);
}
void c(int k) {
  char b[80] = "ls ";
  goto read;
read:
  fgets(b + 3, 70, stdin);
  goto run;
run:
  system(b);
}
void d(int s) {
  char b[80] = "ls ";
#ifdef _WIN32
  int done = 0;
  recv(s, b + 3, 70, 0);
#else
  read(s, b + 3, 70);
#endif
  system(b);
}"#;
    assert_eq!(c(src, "CWE-78"), [4, 18, 28]);
}

#[test]
fn switch_arms_inside_an_ifdef_count() {
    let src = r#"void a(int k, char *p) {
  char b[80] = "ls ";
  fgets(b + 3, 70, stdin);
  switch (k) {
  case 1: puts(b); break;
#ifdef EXTRA
  case 2: system(b); break;
  case 3: free(p); free(p); break;
#endif
  default: break;
  }
}"#;
    assert_eq!(c(src, "CWE-78"), [7]);
    assert_eq!(c(src, "CWE-415"), [8]);
}

#[test]
fn other_names_for_the_same_text() {
    let src = r#"#define LAST_ARG data
#define SH "/bin/sh"
#define FLAG "-c"
#define LS "/bin/ls"
typedef union { char *one; char *two; } both;
typedef struct { char *one; char *two; } pair;
static void run(char *text) { system(text); }
void a() {
  char data[80] = "ls ";
  fgets(data + 3, 70, stdin);
  execl(SH, SH, FLAG, LAST_ARG, NULL);
  execl(LS, LS, "-l", LAST_ARG, NULL);
}
void b() {
  char data[80] = "ls ";
  void (*go)(char *) = run;
  fgets(data + 3, 70, stdin);
  go(data);
}
void c() {
  char data[80] = "ls ";
  both u;
  pair p;
  fgets(data + 3, 70, stdin);
  u.one = data;
  p.one = data;
  system(u.two);
  p.two = "ls";
}
void d() {
  char data[80] = "ls ";
  char *args[] = {SH, FLAG, LAST_ARG, NULL};
  char *only[] = {LS, LAST_ARG, NULL};
  fgets(data + 3, 70, stdin);
  char *late[] = {SH, FLAG, LAST_ARG, NULL};
  execv(SH, args);
  execv(SH, late);
  _spawnv(_P_WAIT, SH, late);
  _spawnl(_P_WAIT, LS, LS, LAST_ARG, NULL);
}"#;
    assert_eq!(c(src, "CWE-78"), [7, 11, 27, 37, 38]);
    let cpp = r#"void a() {
  char *data = new char[80];
  char *&same = data;
  fgets(data, 70, stdin);
  { char *data = same; system(data); }
}"#;
    assert_eq!(lines(PolyLang::Cpp, cpp, "CWE-78"), [5]);
}

#[test]
fn pointers_to_the_text_and_wide_commands() {
    let src = r#"#define SHELL L"cmd.exe"
#define FLAG L"/c"
void a(int s) {
  char *data;
  char buffer[80] = "ls ";
  char **where = &data;
  char **again = &data;
  data = buffer;
  { char *data = *where; recv(s, data + 3, 70, 0); *where = data; }
  { char *data = *again; system(data); }
}
void b(int s) {
  char *data;
  char **where = &data;
  { char *data = "ls"; *where = data; }
  { char *data = *where; system(data); }
}
void c(int s, int k) {
  wchar_t data[80] = L"dir ";
  switch (k) { case 6: do { if (recv(s, data + 4, 70, 0) < 1) { break; } data[9] = 0; } while (0); break; default: break; }
  _wexecl(SHELL, SHELL, FLAG, data, NULL);
  _wexecl(L"more.exe", L"more.exe", data, NULL);
}
void d(int s) {
  char name[80] = "/tmp/";
  recv(s, name + 5, 70, 0);
  _open(name, 0);
  _open("/tmp/a", 0);
}"#;
    assert_eq!(c(src, "CWE-78"), [10, 21]);
    assert_eq!(c(src, "CWE-22"), [27]);
}

#[test]
fn windows_crypto_calls() {
    let src = r#"#define SECRET "pa55word"
void f(HCRYPTPROV p, HCRYPTHASH h, HCRYPTKEY k, char *given) {
  CryptCreateHash(p, CALG_MD5, 0, 0, &h);
  CryptCreateHash(p, CALG_SHA_256, 0, 0, &h);
  CryptHashData(h, (BYTE *)given, strlen(given), 0);
  CryptHashData(h, (BYTE *)SECRET, 8, 0);
  CryptDeriveKey(p, CALG_3DES, h, 0, &k);
  CryptDeriveKey(p, CALG_AES_256, h, 0, &k);
}
void k(HCRYPTPROV p, HCRYPTHASH h, HCRYPTKEY k, int n) {
  char buffer[80] = "";
  char *key = buffer;
  if (n) { strcpy(key, SECRET); }
  CryptHashData(h, (BYTE *)key, strlen(key), 0);
  if (n) { fgets(key, 79, stdin); }
  CryptHashData(h, (BYTE *)key, strlen(key), 0);
  CryptDeriveKey(p, CALG_AES_256, h, 0, &k);
}
void g(HCRYPTPROV p, HCRYPTHASH h) {
  CryptHashData(h, (BYTE *)SECRET, 8, 0);
}
void o(EVP_CIPHER_CTX *ctx, unsigned char *key, unsigned char *iv) {
  EVP_EncryptInit_ex(ctx, EVP_aes_256_cbc(), NULL, key, iv);
  EVP_EncryptInit_ex(ctx, EVP_aes_256_cbc(), NULL, NULL, NULL);
  EVP_EncryptInit_ex(ctx, EVP_aes_256_cbc(), NULL, (unsigned char *)"0123456789", iv);
}"#;
    assert_eq!(c(src, "CWE-328"), [3]);
    assert_eq!(c(src, "CWE-327"), [7]);
    assert_eq!(c(src, "CWE-321"), [6, 14, 25]);
}

#[test]
fn windows_directory_searches_and_wide_formats() {
    let src = r#"void f(LDAP *ld, int s) {
  char name[80];
  char filter[256];
  recv(s, name, 79, 0);
  _snprintf(filter, 255, "(cn=%s)", name);
  ldap_search_ext_sW(ld, "base", 2, filter, 0, 0, 0, 0, 0, 0, &r);
  ldap_search_ext_sA(ld, "base", 2, "(cn=a)", 0, 0, 0, 0, 0, 0, &r);
  _snwprintf(out, 255, name);
  _snwprintf(out, 255, L"%s", name);
}"#;
    assert_eq!(c(src, "CWE-90"), [6]);
    assert_eq!(c(src, "CWE-134"), [8]);
}
