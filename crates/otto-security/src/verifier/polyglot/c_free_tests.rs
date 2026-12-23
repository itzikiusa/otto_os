//! Double free and use after free.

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
fn a_second_free_is_reported() {
    let src = r#"void f(int n) {
  char *p = malloc(n);
  free(p);
  free(p);
  p = NULL;
  free(p);
  p = malloc(n);
  free(p);
  p = malloc(n);
  free(p);
}
void either(int n) {
  char *p = malloc(n);
  if (n > 3) { free(p); }
  free(p);
}
void left(int n) {
  char *p = malloc(n);
  if (n > 3) { free(p); return; }
  free(p);
}
void null_or_freed(int n) {
  char *p = NULL;
  if (n > 3) { p = malloc(n); free(p); }
  if (n > 4) { free(p); }
}
void two(char **list, struct node *s) {
  free(s->a); free(s->b); free(s);
  free(s);
}"#;
    assert_eq!(c(src, "CWE-415"), [4, 25, 29]);
}

#[test]
fn reads_after_a_free_are_reported() {
    let src = r#"int f(struct item *p) {
  free(p);
  return p->size;
}
char *g(char *s) {
  char *copy = strdup(s);
  free(copy);
  return copy;
}
void h(int n) {
  int *p = malloc(n);
  free(p);
  show(p[0]);
}
void i(int n) {
  char *p = malloc(n);
  free(p);
  puts(p);
}
int j(struct item *p) {
  int size = p->size;
  free(p);
  printf("%zu", sizeof(p->size));
  return size;
}
void k(struct item *p) {
  free(p);
  p = make();
  show(p->size);
}
void l(struct item *p) {
  if (p && p->refs == 0) { free(p); p = NULL; }
  if (p) { show(p->size); }
}
void m(struct item *p) {
  free(p);
  if (p == NULL) { return; }
  show(p->size);
}"#;
    assert_eq!(c(src, "CWE-416"), [3, 8, 13, 18, 38]);
}

#[test]
fn loops_and_jumps_keep_their_order() {
    let src = r#"void list(struct item *p) {
  while (p) { struct item *next = p->next; free(p); p = next; }
}
void late(struct item *p) {
  for (; p; p = p->next)
    free(p);
}
void many(int n) {
  for (int i = 0; i < n; i++) { char *p = malloc(n); use(p); free(p); }
}
void cleanup(int n) {
  char *p = malloc(n);
  if (n > 3) { free(p); goto out; }
  use(p);
out:
  free(p);
}
void once(int n) {
  char *p = malloc(n);
  do { if (n > 3) { break; } free(p); p = NULL; } while (0);
  free(p);
}
void step(int n) {
  char *p;
  goto start;
start:
  p = malloc(n);
  free(p);
  goto end;
end:
  free(p);
}
void sides(int n) {
  char *p = malloc(n);
#ifdef _WIN32
  free(p);
#else
  free(p);
#endif
}
void arms(int n) {
  char *p = malloc(n);
  switch (n) { case 1: free(p); break; case 2: free(p); break; default: free(p); break; }
  switch (n) { case 1: free(p); break; }
}"#;
    assert_eq!(c(src, "CWE-416"), [5]);
    assert_eq!(c(src, "CWE-415"), [31, 44]);
}

#[test]
fn a_pointer_somebody_else_can_set_is_not_followed() {
    let src = r#"void a(int n) {
  char *p = malloc(n);
  free(p);
  renew(&p);
  free(p);
}
void b(int n) {
  char *p = malloc(n);
  char **where = &p;
  free(p);
  renew(where);
  free(p);
}
void c(int n) {
  char *p = malloc(n);
  SAFE_FREE(p);
  free(p);
}
void d(int n) {
  char *p = malloc(n);
  char **where = &p;
  free(*where);
  free(p);
}"#;
    assert_eq!(c(src, "CWE-415"), [23]);
    assert!(c(src, "CWE-416").is_empty());
}

#[test]
fn helpers_of_the_same_file_are_followed() {
    let src = r#"static void drop(char *text) { free(text); }
static void look(char *text) { }
static void show(char *text) { puts(text); }
static void renew(char **text) { *text = malloc(3); }
void a(int n) {
  char *p = malloc(n);
  drop(p);
  look(p);
  free(p);
}
void b(int n) {
  char *p = malloc(n);
  void (*run)(char *) = show;
  free(p);
  run(p);
}
void c(int n) {
  char *p = malloc(n);
  free(p);
  renew(&p);
  free(p);
}
static void die(char *why) { puts(why); exit(1); }
_Noreturn void stop(void);
static void warn(char *why) { puts(why); if (why[0]) { exit(1); } }
void last(int n) { char *p = malloc(n); free(p); die("x"); puts(p); }
void end(int n) { char *p = malloc(n); free(p); stop(); puts(p); }
void on(int n) { char *p = malloc(n); free(p); warn("x"); puts(p); }
void d(int n) {
  char *p = malloc(n);
  show(p);
  drop(p);
}
static char *used_up(char *p) { free(p); return p; }
void e(int n) {
  char *p = used_up(malloc(n));
  puts(p);
}
void f(int n) { used_up(malloc(n)); }"#;
    assert_eq!(c(src, "CWE-415"), [9]);
    assert_eq!(c(src, "CWE-416"), [15, 28, 37]);
}

#[test]
fn a_condition_asked_twice_goes_the_same_way() {
    let src = r#"void a(int own, int n) {
  char *p = malloc(n);
  if (own) { free(p); }
  if (own) { puts(p); }
}
void b(int own, int n) {
  char *p = malloc(n);
  if (own) { free(p); }
  if (!own) { puts(p); free(p); }
}
void c(int own, int n) {
  char *p = malloc(n);
  if (own) { free(p); }
  own = next(n);
  if (own) { puts(p); }
}
void d(int own, int n) {
  char *p = malloc(n);
  if (own) { free(p); }
  p = malloc(n);
  if (own) { puts(p); }
}
void e(int n) {
  char *p = malloc(n);
  for (int i = 0; i < 1; i++) { free(p); }
  for (int j = 0; j < n; j++) { puts(p); }
}
void f(int n) {
  char *p = malloc(n);
  for (int i = 0; i < n; i++) { free(p); break; }
  puts(p);
}
void g(int own, int n) {
  char *p = malloc(n);
  if (own) { free(p); } else { puts(p); }
  if (own) { puts("done"); } else { free(p); }
}"#;
    assert_eq!(c(src, "CWE-416"), [4, 26]);
    assert!(c(src, "CWE-415").is_empty());
}

#[test]
fn delete_and_references() {
    let src = r#"void a() {
  Item *p = new Item;
  delete p;
  delete p;
}
void b() {
  Item *p = new Item[4];
  Item *&same = p;
  delete[] same;
  delete[] p;
}
void c() {
  Item *p = new Item;
  delete p;
  renew(p);
  p->run();
}
void d() {
  Item *p = new Item;
  delete p;
  p->run();
}
void show(Item *item) { item->run(); }
void e() {
  Item *p = new Item;
  delete p;
  show(p);
}
void f() {
  Item *p = new Item;
  auto done = [&]() { p = new Item; };
  delete p;
  done();
  delete p;
}
void g(std::vector<Item *> &items, Item *p) {
  delete p;
  for (Item *p : items) { p->run(); delete p; }
  if (Item *p = find(items)) { p->run(); delete p; }
  while (Item *p = find(items)) { p->run(); delete p; }
  printf("%p", p);
  for (Item *q : items) { delete q; q->run(); }
}
struct Box { Item *p; ~Box() { delete p; } void reset() { delete p; p = new Item; } };"#;
    assert_eq!(lines(PolyLang::Cpp, src, "CWE-415"), [4, 10]);
    assert_eq!(lines(PolyLang::Cpp, src, "CWE-416"), [21, 27, 42]);
}
