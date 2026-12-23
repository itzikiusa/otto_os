//! Checks of a URL in Java: lists it has to be on, parts it must not have, hosts it must not reach.

use super::java_rules::{enclosing_method, is_reassigned};
use super::*;
use crate::verifier::url_safety::{self, url_facts};

/// A collection of addresses somebody registered: `client.redirectUris()`, `corsOrigins`.
fn is_address_list(name: &str) -> bool {
    let name = name.trim_end_matches("()");
    let name = name.rsplit('.').next().unwrap_or(name).to_ascii_lowercase();
    ["uris", "urls", "hosts", "origins", "domains"]
        .iter()
        .any(|w| name.ends_with(w))
        && ![
            "block", "black", "deny", "denied", "forbid", "refuse", "private", "seen", "visited",
        ]
        .iter()
        .any(|w| name.contains(w))
}

/// `Set.of("a", "b")` and its older siblings.
pub(super) fn builds_fixed_list(text: &str) -> bool {
    [
        "Set.of(",
        "List.of(",
        "Arrays.asList(",
        "ImmutableSet.of(",
        "ImmutableList.of(",
        "Lists.newArrayList(",
        "Sets.newHashSet(",
    ]
    .iter()
    .any(|way| text.starts_with(way))
}

/// `requirePublicHost(host)`, `assertPublicAddress(addr)`: a method that throws for other hosts.
fn refuses_private_hosts(method: &str) -> bool {
    let name = method.to_ascii_lowercase();
    let throws = ["require", "assert", "ensure", "check", "validate", "verify"]
        .iter()
        .any(|w| name.starts_with(w));
    throws
        && name.contains("public")
        && ["host", "address", "url", "uri", "ip"]
            .iter()
            .any(|w| name.ends_with(w))
}

/// The code belongs to a servlet, which is only called below the path it is mapped to. A filter
/// sees every path, also `//other.host`.
fn is_in_servlet(node: Node<'_>, source: &str) -> bool {
    let mut cur = node;
    while let Some(parent) = cur.parent() {
        cur = parent;
        if cur.kind() == "class_declaration" {
            return cur
                .child_by_field_name("superclass")
                .is_some_and(|base| source[base.byte_range()].ends_with("Servlet"));
        }
    }
    false
}

impl<'a> MethodEvaluator<'a> {
    /// The other half of `x == null || allowed.contains(x)`, or of `x != null && !allowed.contains(x)`
    /// when that did not hold: a missing `x` holds no text, so the check counts for every `x`.
    pub(super) fn beside_null_check(&self, test: Node<'a>, holds: bool) -> Option<Node<'a>> {
        let part = |node: Node<'a>, field: &str| node.child_by_field_name(field);
        let (joined_by, compared_by) = if holds { ("||", "==") } else { ("&&", "!=") };
        if self.text(part(test, "operator")?) != joined_by {
            return None;
        }
        let (null_check, rest) = (part(test, "left")?, part(test, "right")?);
        if null_check.kind() != "binary_expression"
            || self.text(part(null_check, "operator")?) != compared_by
            || self.text(part(null_check, "right")?) != "null"
        {
            return None;
        }
        let name = self.text(part(null_check, "left")?);
        let mut call = rest;
        while matches!(call.kind(), "unary_expression" | "parenthesized_expression") {
            call = call.named_child(0)?;
        }
        let args = self.arg_nodes(part(call, "arguments"));
        let is_about_name = part(call, "object").is_some_and(|o| self.text(o) == name)
            || matches!(args.as_slice(), [arg] if self.text(*arg) == name);
        is_about_name.then_some(rest)
    }

    /// `request.getServletPath() + rest`: the address starts with the path this servlet answers to,
    /// so it stays on the site.
    pub(super) fn starts_on_this_page(&self, arg_list: Option<Node<'a>>) -> bool {
        let Some(mut first) = self.arg_nodes(arg_list).first().copied() else {
            return false;
        };
        let called = |node: Node<'a>| {
            node.child_by_field_name("name")
                .filter(|_| node.kind() == "method_invocation")
                .map_or("", |n| self.text(n))
        };
        for _ in 0..16 {
            let next = match first.kind() {
                "parenthesized_expression" => first.named_child(0),
                "identifier" => {
                    let method = enclosing_method(first).map_or("", |m| self.text(m));
                    self.nearest_value(first)
                        .filter(|_| !is_reassigned(method, self.text(first)))
                }
                // The context path is empty for an app at the root, so what follows it decides.
                "binary_expression" => first
                    .child_by_field_name("left")
                    .filter(|left| called(*left) != "getContextPath")
                    .or_else(|| first.child_by_field_name("right")),
                _ => {
                    return match called(first) {
                        "getServletPath" => true,
                        "getRequestURI" => is_in_servlet(first, self.source),
                        _ => false,
                    };
                }
            };
            match next {
                Some(node) => first = node,
                None => return false,
            }
        }
        false
    }

    /// `allowed.contains(x)` held.
    pub(super) fn note_listed(&self, list: Node<'a>, item: Node<'a>, env: &mut Env) {
        let name = self.text(list);
        let is_allowed = url_safety::is_allowlist_name(name);
        if is_allowed {
            env.mark_allowlisted(self.text(item));
        }
        let is_text = self.resolve_receiver_class(list, env).as_deref() == Some("String");
        if is_text || !(is_allowed || is_address_list(name)) {
            return;
        }
        // `allowed.contains(normalize(url))`
        let made_from = item
            .child_by_field_name("name")
            .map(|n| self.text(n).to_ascii_lowercase())
            .filter(|n| ["normal", "canonical"].iter().any(|w| n.starts_with(w)))
            .map(|_| self.arg_nodes(item.child_by_field_name("arguments")));
        match made_from.as_deref() {
            Some([url]) => env.mark_validated_url(self.text(*url)),
            _ if !is_allowed && item.kind() == "identifier" => {
                env.mark_validated_url(self.text(item));
            }
            _ => {}
        }
    }

    /// The class of `expr` is `java.net.URI`, whose parser refuses spaces, backslashes and control
    /// characters.
    fn is_uri(&self, expr: Node<'a>, env: &Env) -> bool {
        self.resolve_receiver_class(expr, env).as_deref() == Some("URI")
    }

    /// `uri.isAbsolute()` and `url.startsWith("//")` did not hold.
    pub(super) fn note_refused_uri(&self, check: Node<'a>, env: &mut Env) {
        let Some(object) = check.child_by_field_name("object") else {
            return;
        };
        let args = self.arg_nodes(check.child_by_field_name("arguments"));
        let method = check
            .child_by_field_name("name")
            .map_or("", |n| self.text(n));
        match (method, args.as_slice()) {
            ("isAbsolute", []) if self.is_uri(object, env) => {
                let parsed = url_facts::NO_BACKSLASH | url_facts::TRIMMED | url_facts::PRINTABLE;
                env.note_url_fact(self.text(object), parsed | url_facts::NO_SCHEME);
            }
            ("startsWith", [start]) if self.text(*start) == "\"//\"" => {
                // Without a scheme, only `//` starts a host.
                let no_host = url_facts::NO_EXTRA_SLASH | url_facts::HOST_CHECKED;
                env.note_url_fact(self.text(object), no_host);
            }
            _ => {}
        }
    }

    /// `uri.getHost() == null` holds.
    pub(super) fn note_missing_authority(&self, compared: Node<'a>, env: &mut Env) {
        let side = |field: &str| compared.child_by_field_name(field);
        let (Some(left), Some(right)) = (side("left"), side("right")) else {
            return;
        };
        let call = match (left.kind(), right.kind()) {
            (_, "null_literal") => left,
            ("null_literal", _) => right,
            _ => return,
        };
        let reads_host = matches!(
            call.child_by_field_name("name").map(|n| self.text(n)),
            Some("getHost" | "getAuthority" | "getRawAuthority")
        );
        if let Some(uri) = call.child_by_field_name("object").filter(|_| reads_host) {
            if self.is_uri(uri, env) {
                env.note_url_fact(self.text(uri), url_facts::HOST_CHECKED);
            }
        }
    }

    /// `requirePublicHost(uri.getHost());` returned, so the host is a public one.
    pub(super) fn note_public_host(&self, method: &str, args: &[Node<'a>], env: &mut Env) {
        if !refuses_private_hosts(method) {
            return;
        }
        // A result nobody looks at is no check.
        let root = self.file_tree.root_node();
        let answers = find_method_in_tree(root, self.source, method, args.len())
            .and_then(|m| m.child_by_field_name("type"))
            .is_some_and(|t| self.text(t) == "boolean");
        if let (false, [host]) = (answers, args) {
            env.mark_validated_url(self.text(*host));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::java_rules_tests::{check, check_body};

    #[test]
    fn the_address_of_a_new_resource_is_no_redirect() {
        check(
            r#"
class A {
  Response a(HttpServletRequest req) {
    return Response.status(201).location(URI.create(req.getParameter("u"))).build(); //-601
  }
  Response b(HttpServletRequest req) {
    return Response.status(Status.FOUND).location(URI.create(req.getParameter("u"))).build(); //+601
  }
}
"#,
        );
    }

    #[test]
    fn a_missing_value_does_not_undo_a_check() {
        check_body(
            r#"
        if (t != null && !Lists.newArrayList("web", "thumb").contains(t)) { throw new IOException("x"); }
        new FileInputStream("/srv/" + t); //-22
        String u = req.getParameter("u");
        if (u != null && !Lists.newArrayList("web", "thumb").contains(host)) { throw new IOException("x"); }
        new FileInputStream("/srv/" + u); //+22
        String v = req.getParameter("v");
        if (on && !List.of("web", "thumb").contains(v)) { throw new IOException("x"); }
        new FileInputStream("/srv/" + v); //+22
        "#,
        );
    }

    #[test]
    fn an_address_that_starts_with_the_servlet_path_stays_on_the_site() {
        check(
            r#"
class A extends HttpServlet {
  void a(HttpServletRequest req, HttpServletResponse res) throws IOException {
    String path = req.getPathInfo();
    res.sendRedirect(req.getServletPath() + path + "/"); //-601
    res.sendRedirect(req.getContextPath() + req.getServletPath() + path); //-601
    res.sendRedirect(req.getContextPath() + path); //+601
    res.sendRedirect(path + req.getServletPath()); //+601
  }
  void b(HttpServletRequest req, HttpServletResponse res) throws IOException {
    String base = req.getRequestURI();
    String url = base + req.getParameter("b") + "/";
    res.sendRedirect(url); //-601
  }
  void c(HttpServletRequest req, HttpServletResponse res) throws IOException {
    String url = req.getServletPath();
    if (req.getParameter("next") != null) { url = req.getParameter("next"); }
    res.sendRedirect(url); //+601
  }
}
"#,
        );
        check(
            r#"
class B implements Filter {
  void a(HttpServletRequest req, HttpServletResponse res) throws IOException {
    res.sendRedirect(req.getRequestURI() + "/"); //+601
  }
}
"#,
        );
    }

    #[test]
    fn a_registered_address_is_a_safe_target() {
        check(
            r#"
class A {
  void a(HttpServletRequest req, HttpServletResponse res, Client client) throws Exception {
    URI target = URI.create(req.getParameter("u"));
    if (!client.redirectUris().contains(target)) { throw new IOException("x"); }
    res.sendRedirect(target.toString()); //-601
    URI other = URI.create(req.getParameter("o"));
    if (!client.blockedUris().contains(other)) { throw new IOException("x"); }
    res.sendRedirect(other.toString()); //+601
  }
  void b(HttpServletRequest req) throws Exception {
    String url = req.getParameter("u");
    if (!allowedUrls.contains(normalizeUrl(url))) { throw new IOException("x"); }
    new URL(url).openStream(); //-918
    String second = req.getParameter("s");
    if (!allowedUrls.contains(shorten(second))) { throw new IOException("x"); }
    new URL(second).openStream(); //+918
  }
}
"#,
        );
    }

    #[test]
    fn a_uri_without_scheme_and_host_stays_on_the_site() {
        let body = |checks: &str, mark: &str| {
            check_body(&format!(
                "URI uri = new URI(t);\nif ({checks}) {{ return; }}\nres.sendRedirect(uri.toString()); //{mark}601"
            ));
        };
        body(
            "uri.isAbsolute() || uri.getRawAuthority() != null || !t.startsWith(\"/\") || t.startsWith(\"//\")",
            "-",
        );
        body("uri.isAbsolute() || t.startsWith(\"//\")", "-");
        body("uri.isAbsolute() || uri.getHost() != null", "+");
        body("uri.getHost() != null || t.startsWith(\"//\")", "+");
        body(
            "uri.isAbsolute() && uri.getHost() != null && t.startsWith(\"//\")",
            "+",
        );
    }

    #[test]
    fn a_host_that_must_be_public_can_be_fetched() {
        check(
            r#"
class A {
  void a(HttpServletRequest req) throws Exception {
    URL url = new URL(req.getParameter("u"));
    requirePublicHost(url.getHost());
    url.openStream(); //-918
    URL other = new URL(req.getParameter("o"));
    checkPublicHost(other.getHost());
    other.openStream(); //+918
    URL third = new URL(req.getParameter("p"));
    logPublicHost(third.getHost());
    third.openStream(); //+918
  }
  private void requirePublicHost(String host) { if (isPrivate(host)) { throw new IllegalArgumentException("x"); } }
  private boolean checkPublicHost(String host) { return !isPrivate(host); }
}
"#,
        );
    }
}
