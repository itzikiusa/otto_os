//! What protects a login in Java: cookie flags, first accounts and checks of forged requests.

use super::java_rules::enclosing_method;
use super::*;

/// Words in the name or value of a cookie that lets its holder in.
const LOGIN_WORDS: &[&str] = &[
    "session",
    "token",
    "jwt",
    "secret",
    "credential",
    "passw",
    "authoriz",
];

/// Ways to log in where the browser sends the proof with every request.
const LOGIN_PAGES: &[&str] = &["formLogin(", "oauth2Login(", "saml2Login(", "rememberMe("];

/// What the method that made a cookie does with it before sending it.
#[derive(Default)]
struct CookieFlags {
    secure: bool,
    secure_off: Option<u64>,
    http_only: bool,
}

/// The text names a login cookie. Pages must be able to read a CSRF token.
fn names_a_login(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    LOGIN_WORDS.iter().any(|w| text.contains(w)) && !text.contains("csrf") && !text.contains("xsrf")
}

impl<'a> MethodEvaluator<'a> {
    /// `None` for a deleted cookie, and when another call gets the cookie: it may set the flags.
    fn cookie_flags(&self, cookie: Node<'a>) -> Option<CookieFlags> {
        let mut flags = CookieFlags::default();
        if cookie.kind() != "identifier" {
            return Some(flags);
        }
        let name = self.text(cookie);
        let mut stack = vec![enclosing_method(cookie)?];
        while let Some(cur) = stack.pop() {
            stack.extend(cur.named_children(&mut cur.walk()));
            if cur.kind() != "method_invocation" {
                continue;
            }
            let part = |field: &str| cur.child_by_field_name(field).map_or("", |n| self.text(n));
            let args = part("arguments");
            if part("object") == name {
                match part("name") {
                    "setMaxAge" if args == "(0)" => return None,
                    "setSecure" if args == "(false)" => flags.secure_off = Some(self.line_of(cur)),
                    "setSecure" => flags.secure = true,
                    "setHttpOnly" => flags.http_only |= args != "(false)",
                    _ => {}
                }
            } else if part("name") != "addCookie" {
                let gets_cookie = self
                    .arg_nodes(cur.child_by_field_name("arguments"))
                    .into_iter()
                    .any(|a| self.text(a) == name);
                if gets_cookie {
                    return None;
                }
            }
        }
        Some(flags)
    }

    /// `new Cookie("token", t)`, also when the name or value comes from a call like
    /// `setCookie(res, ACCESS_TOKEN, t)` in this file.
    fn is_login_cookie(&self, made: Node<'a>) -> bool {
        let args = self.arg_nodes(made.child_by_field_name("arguments"));
        let [name, value] = args.as_slice() else {
            return false;
        };
        if self.text(*value) == "\"\"" {
            return false;
        }
        if names_a_login(self.text(*name)) || names_a_login(self.text(*value)) {
            return true;
        }
        let Some(method) = enclosing_method(made) else {
            return false;
        };
        let own_name = method
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        let is_given = name.kind() == "identifier"
            && method
                .child_by_field_name("parameters")
                .is_some_and(|list| {
                    list.named_children(&mut list.walk()).any(|p| {
                        p.child_by_field_name("name").map(|n| self.text(n))
                            == Some(self.text(*name))
                    })
                });
        if !is_given {
            return false;
        }
        let mut stack = vec![self.file_tree.root_node()];
        while let Some(cur) = stack.pop() {
            let is_call = cur.kind() == "method_invocation"
                && cur.child_by_field_name("name").map(|n| self.text(n)) == Some(own_name);
            let args = cur.child_by_field_name("arguments");
            if is_call && args.is_some_and(|a| names_a_login(self.text(a))) {
                return true;
            }
            stack.extend(cur.named_children(&mut cur.walk()));
        }
        false
    }

    pub(super) fn check_cookie_flags(&mut self, line: u64, cookie: Node<'a>) {
        let made = self.given_value(cookie);
        if !self.text(made).starts_with("new Cookie(") {
            return;
        }
        let Some(flags) = self.cookie_flags(cookie) else {
            return;
        };
        let is_login = self.is_login_cookie(made);
        let insecure = match flags.secure_off {
            _ if flags.secure => None,
            Some(off) => Some(off).filter(|_| is_login),
            None => Some(line),
        };
        if let Some(line) = insecure {
            self.report(
                line,
                "CWE-614",
                "otto.verifier.java.cookie-without-secure",
                "The cookie is sent without the Secure flag, so it can travel over plain HTTP.",
            );
        }
        if is_login && !flags.http_only {
            self.report(
                self.line_of(made),
                "CWE-1004",
                "otto.verifier.java.cookie-without-httponly",
                "A login cookie without the HttpOnly flag can be read by any script on the page.",
            );
        }
    }

    /// `user.username("admin").password("…").role(ADMIN)`: an account everyone can log in to.
    pub(super) fn creates_account(&self, method: &str, object: Option<Node<'a>>) -> bool {
        let Some(object) = object.filter(|_| method == "password") else {
            return false;
        };
        let mut whole = object;
        while let Some(outer) = whole
            .parent()
            .filter(|p| p.kind() == "method_invocation")
            .filter(|p| p.child_by_field_name("object") == Some(whole))
        {
            whole = outer;
        }
        let text = self.text(whole);
        let has = |names: &[&str]| names.iter().any(|n| text.contains(n));
        has(&[".username(", ".userName(", ".withUsername("])
            && has(&[".role(", ".roles(", ".authorities("])
    }

    /// `http.csrf(c -> c.disable())` next to a login page: another site can send requests with the
    /// cookie of a user who is logged in.
    pub(super) fn check_csrf_off(&mut self, method: &str, list: Node<'a>) {
        if !self.source.contains("HttpSecurity") {
            return;
        }
        let Some(call) = list.parent() else {
            return;
        };
        let is_off = match method {
            "csrf" => self.text(list).contains("disable"),
            _ => call
                .child_by_field_name("object")
                .is_some_and(|o| self.text(o).ends_with(".csrf()")),
        };
        let Some(body) = enclosing_method(call).filter(|_| is_off) else {
            return;
        };
        let text = self.text(body);
        let has_login = LOGIN_PAGES.iter().any(|page| {
            text.match_indices(page).any(|(at, _)| {
                let mut open = 1;
                let mut settings = text[at + page.len()..]
                    .split_inclusive(['(', ')'])
                    .take_while(|part| {
                        let goes_on = open > 0;
                        open += if part.ends_with('(') { 1 } else { -1 };
                        goes_on
                    });
                !settings.any(|part| part.contains("disable"))
            })
        });
        // Without a session there is no cookie another site could use.
        if has_login && !self.source.contains("STATELESS") {
            let line = call
                .child_by_field_name("name")
                .map_or(self.line_of(call), |n| self.line_of(n));
            self.report(
                line,
                "CWE-352",
                "otto.verifier.java.csrf-disabled",
                "CSRF protection is off for an app with a login page. Keep it on.",
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::java_rules_tests::{check, check_body};

    #[test]
    fn a_login_cookie_needs_both_flags() {
        check_body(
            r#"
Cookie a = new Cookie("access_token", host); //+1004
a.setSecure(true);
res.addCookie(a); //-614
Cookie b = new Cookie("access_token", host); //-1004
b.setHttpOnly(true);
b.setSecure(true);
res.addCookie(b); //-614
Cookie c = new Cookie("theme", host); //-1004
c.setSecure(false); //-614
res.addCookie(c); //-614
Cookie d = new Cookie("sessionId", host); //+1004
d.setSecure(false); //+614
d.setHttpOnly(false);
res.addCookie(d);
Cookie e = new Cookie("sessionId", ""); //-1004
e.setMaxAge(0);
res.addCookie(e); //-614
Cookie f = new Cookie("XSRF-TOKEN", host); //-1004
f.setSecure(true);
res.addCookie(f);
Cookie g = new Cookie("sessionId", host); //-1004
protect(g);
res.addCookie(g); //-614
"#,
        );
    }

    #[test]
    fn a_helper_that_sets_cookies_is_judged_by_its_callers() {
        let class = |name: &str, mark: &str| {
            check(&format!(
                r#"
class A {{
  void a(HttpServletResponse res, String v) {{ put(res, {name}, v); }}
  private void put(HttpServletResponse res, String key, String value) {{
    Cookie c = new Cookie(key, value); //{mark}1004
    c.setSecure(true);
    res.addCookie(c);
  }}
}}
"#
            ));
        };
        class("PREFIX + ACCESS_TOKEN", "+");
        class("PREFIX + LANGUAGE", "-");
    }

    #[test]
    fn an_account_with_a_password_in_the_source_is_reported() {
        check(
            r#"
class A {
  void a(String given) {
    String name = "admin";
    String first = "s3cret-Start";
    users.save(NewUser.builder().username(name).password(first).role(Role.ADMIN).build()); //+798
    users.save(NewUser.builder().username(name).password(given).role(Role.ADMIN).build()); //-798
    users.save(NewUser.builder().username(name).password("").role(Role.ADMIN).build()); //-798
    users.save(User.withUsername("user").password("{noop}").roles("USER").build()); //-798
    users.save(User.withUsername("user").password("{noop}s3cret-Start").roles("USER").build()); //+798
    Db.builder().url(given).username("sa").password("s3cret-Start").build(); //-798
  }
}
"#,
        );
    }

    #[test]
    fn a_login_page_needs_csrf_protection() {
        let class = |settings: &str| {
            check(&format!(
                r#"
class A {{
  SecurityFilterChain a(HttpSecurity http) throws Exception {{
{settings}
    return http.build();
  }}
}}
"#
            ));
        };
        class("http.csrf(c -> c.disable()); //+352\nhttp.oauth2Login(Customizer.withDefaults());");
        class("http.csrf(AbstractHttpConfigurer::disable) //+352\n.formLogin(f -> f.loginPage(\"/in\"));");
        class("http.csrf().disable() //+352\n.formLogin();");
        class("http.csrf(c -> c.disable()); //-352\nhttp.httpBasic(withDefaults());");
        class("http.csrf(c -> c.disable()); //-352\nhttp.formLogin(f -> f.disable());");
        class("http.csrf(c -> c.disable()); //-352\nhttp.formLogin(withDefaults()).sessionManagement(s -> s.sessionCreationPolicy(STATELESS));");
        class("http.csrf(withDefaults()); //-352\nhttp.formLogin(withDefaults());");
    }
}
