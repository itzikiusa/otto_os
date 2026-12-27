//! Java settings that are unsafe whatever the input: short keys, old ciphers, a fixed IV, TLS checks
//! that accept anything, unsigned tokens. Also regular expressions taken from the request.

use super::java_rules::{enclosing_method, find_type, is_reassigned};
use super::*;

/// The smallest key size still accepted for an algorithm.
fn min_key_size(algorithm: &str) -> Option<i64> {
    match algorithm.to_ascii_uppercase().as_str() {
        "RSA" | "DSA" | "DH" | "DIFFIEHELLMAN" => Some(2048),
        "EC" | "ECDSA" | "ECDH" => Some(224),
        "AES" => Some(128),
        _ => None,
    }
}

/// `secp112r1` is 112 bits, `X9.62 prime192v2` is 192.
fn curve_size(name: &str) -> Option<i64> {
    name.split(|c: char| !c.is_ascii_digit())
        .find(|run| run.len() == 3)?
        .parse()
        .ok()
}

fn is_weak_cipher(name: &str) -> bool {
    let name = name.to_ascii_uppercase();
    ["DES", "RC2", "RC4", "ARCFOUR", "BLOWFISH", "SKIPJACK"]
        .iter()
        .any(|weak| name.contains(weak))
}

fn statements<'t>(block: Node<'t>) -> Vec<Node<'t>> {
    block
        .named_children(&mut block.walk())
        .filter(|s| !s.kind().ends_with("comment"))
        .collect()
}

fn text_of<'t>(node: Node<'t>, source: &'t str) -> &'t str {
    &source[node.byte_range()]
}

/// The block only says `return true;`.
fn returns_true(block: Node<'_>, source: &str) -> bool {
    matches!(statements(block)[..], [only]
        if text_of(only, source).split_whitespace().collect::<String>() == "returntrue;")
}

/// Every `method` in this class body accepts whatever it is given.
fn accepts_anything(class_body: Node<'_>, source: &str, method: &str) -> bool {
    let bodies: Vec<_> = class_body
        .named_children(&mut class_body.walk())
        .filter(|m| {
            m.kind() == "method_declaration"
                && m.child_by_field_name("name")
                    .is_some_and(|n| text_of(n, source) == method)
        })
        .filter_map(|m| m.child_by_field_name("body"))
        .collect();
    !bodies.is_empty()
        && bodies.into_iter().all(|body| {
            if method == "verify" {
                return returns_true(body, source);
            }
            statements(body)
                .into_iter()
                .all(|s| text_of(s, source) == "return;")
        })
}

impl<'a> MethodEvaluator<'a> {
    /// The expression a variable or field of this file was given, or the expression itself.
    pub(super) fn given_value(&self, expr: Node<'a>) -> Node<'a> {
        if expr.kind() != "identifier" {
            return expr;
        }
        if let Some(value) = self.nearest_value(expr) {
            return value;
        }
        let name = self.text(expr);
        let mut class = expr;
        while let Some(parent) = class.parent() {
            class = parent;
            if class.kind() != "class_body" {
                continue;
            }
            let field = class
                .named_children(&mut class.walk())
                .filter(|f| f.kind() == "field_declaration")
                .filter_map(|f| f.child_by_field_name("declarator"))
                .find(|d| d.child_by_field_name("name").map(|n| self.text(n)) == Some(name));
            if let Some(field) = field {
                return field
                    .child_by_field_name("value")
                    .filter(|_| !is_reassigned(self.source, name))
                    .unwrap_or(expr);
            }
        }
        expr
    }

    /// `new X()` or `new X() { … }` where X's `method` accepts whatever it is given.
    fn builds_open_check(&self, expr: Node<'a>, method: &str) -> bool {
        let expr = self.given_value(expr);
        if expr.kind() != "object_creation_expression" {
            return false;
        }
        let anonymous = expr
            .named_children(&mut expr.walk())
            .find(|c| c.kind() == "class_body");
        if let Some(body) = anonymous {
            return accepts_anything(body, self.source, method);
        }
        let Some(class) = expr
            .child_by_field_name("type")
            .map(|t| simple_type_name(self.text(t)))
        else {
            return false;
        };
        if let Some(found) = find_type(self.file_tree.root_node(), self.source, &class) {
            return found
                .child_by_field_name("body")
                .is_some_and(|body| accepts_anything(body, self.source, method));
        }
        self.project.load_class(&class).is_some_and(|file| {
            !imports_conflict_with_class(self.source, &class, None, &file.source)
                && find_type(file.tree.root_node(), &file.source, &class)
                    .and_then(|found| found.child_by_field_name("body"))
                    .is_some_and(|body| accepts_anything(body, &file.source, method))
        })
    }

    fn trusts_every_certificate(&self, managers: Node<'a>) -> bool {
        let value = self.given_value(managers);
        let list = match value.kind() {
            "array_creation_expression" => value
                .named_children(&mut value.walk())
                .find(|c| c.kind() == "array_initializer"),
            "array_initializer" => Some(value),
            _ => None,
        };
        list.is_some_and(|list| {
            list.named_children(&mut list.walk())
                .any(|m| self.builds_open_check(m, "checkServerTrusted"))
        })
    }

    fn accepts_every_host(&self, verifier: Node<'a>) -> bool {
        let value = self.given_value(verifier);
        if value.kind() == "lambda_expression" {
            return value.child_by_field_name("body").is_some_and(|body| {
                self.text(body) == "true"
                    || (body.kind() == "block" && returns_true(body, self.source))
            });
        }
        let text = self.text(value);
        text.ends_with("NoopHostnameVerifier.INSTANCE")
            || text.ends_with("SocketFactory.ALLOW_ALL_HOSTNAME_VERIFIER")
            || matches!(
                text,
                "new NoopHostnameVerifier()" | "new AllowAllHostnameVerifier()"
            )
            || self.builds_open_check(value, "verify")
    }

    /// The code runs only when a setting that names the risk is on, such as `if (trustAll)`.
    fn is_opt_in(&self, node: Node<'a>) -> bool {
        let mut cur = node;
        while let Some(parent) = cur.parent() {
            if parent.kind() == "if_statement"
                && parent.child_by_field_name("consequence") == Some(cur)
            {
                let Some(condition) = parent.child_by_field_name("condition") else {
                    return false;
                };
                // Also what a variable in the condition was read from.
                let mut text = self.text(condition).to_owned();
                let mut parts = vec![condition];
                while let Some(part) = parts.pop() {
                    parts.extend(part.named_children(&mut part.walk()));
                    if part.kind() == "identifier" {
                        let read = self.given_value(part);
                        if read.kind() == "method_invocation" {
                            text.push_str(self.text(read));
                        }
                    }
                }
                let condition = text.to_ascii_lowercase();
                if [
                    "trust",
                    "insecure",
                    "verif",
                    "disable",
                    "selfsigned",
                    "self_signed",
                ]
                .iter()
                .any(|word| condition.contains(word))
                {
                    return true;
                }
            }
            cur = parent;
        }
        false
    }

    /// The algorithm `receiver` was created with: `KeyGenerator.getInstance("AES")`.
    fn algorithm_of(&mut self, receiver: Node<'a>, env: &Env) -> Option<String> {
        let created = self.given_value(receiver);
        if created.kind() != "method_invocation"
            || created.child_by_field_name("name").map(|n| self.text(n)) != Some("getInstance")
        {
            return None;
        }
        let name = created.child_by_field_name("arguments")?.named_child(0)?;
        self.eval_expr(name, &mut env.clone()).as_const_str()
    }

    /// Bytes written in the source: `{1, 2}`, `"text".getBytes()`, or a new array nothing fills.
    pub(super) fn is_fixed_bytes(&self, bytes: Node<'a>) -> bool {
        let value = self.given_value(bytes);
        if value.kind() == "method_invocation" {
            return value.child_by_field_name("name").map(|n| self.text(n)) == Some("getBytes")
                && value
                    .child_by_field_name("object")
                    .is_some_and(|o| self.given_value(o).kind() == "string_literal");
        }
        let literal = match value.kind() {
            "array_initializer" => Some(value),
            "array_creation_expression" => value
                .named_children(&mut value.walk())
                .find(|c| c.kind() == "array_initializer"),
            _ => return false,
        };
        if literal.is_some_and(|l| !l.named_children(&mut l.walk()).all(is_fixed_array_element)) {
            return false;
        }
        let is_field = bytes.kind() == "identifier" && self.nearest_value(bytes).is_none();
        if is_field {
            return literal.is_some();
        }
        // Any other use may fill the array.
        let Some(method) = enclosing_method(bytes) else {
            return false;
        };
        let name = self.text(bytes);
        let mut uses = 0;
        let mut stack = vec![method];
        while let Some(cur) = stack.pop() {
            stack.extend(cur.named_children(&mut cur.walk()));
            uses += usize::from(cur.kind() == "identifier" && self.text(cur) == name);
        }
        // Its declaration and this use.
        bytes.kind() != "identifier" || uses == 2
    }

    /// Settings that are unsafe without any untrusted input, and regular expressions from it.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn check_config_call(
        &mut self,
        line: u64,
        class: Option<&str>,
        method: &str,
        recv_val: &AbstractValue,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
        env: &Env,
    ) {
        let Some(list) = arg_list else {
            return;
        };
        let nodes = statements(list);
        let object = list.parent().and_then(|c| c.child_by_field_name("object"));
        let class = class.unwrap_or("");
        if nodes.is_empty() && class == "PreparedStatement" {
            self.note_prepared_run(line, method, object);
        }
        match (method, class) {
            (
                "init" | "initialize",
                "KeyGenerator" | "KeyPairGenerator" | "AlgorithmParameterGenerator",
            ) => {
                let size = match args.first() {
                    Some(AbstractValue::ConstInt(size)) => Some(*size),
                    _ => nodes
                        .first()
                        .and_then(|n| self.text(self.given_value(*n)).parse::<i64>().ok()),
                };
                let Some(size) = size else {
                    return;
                };
                let least = object
                    .and_then(|o| self.algorithm_of(o, env))
                    .and_then(|name| min_key_size(&name));
                if least.is_some_and(|least| size < least) {
                    self.report_short_key(line);
                }
            }
            ("getInstance", "Cipher" | "KeyGenerator" | "SecretKeyFactory") => {
                if matches!(args.first(), Some(AbstractValue::ConstStr(name)) if is_weak_cipher(name))
                {
                    self.report(
                        line,
                        "CWE-327",
                        "otto.verifier.java.weak-cipher",
                        "A broken or outdated cipher is used. Use AES-GCM or ChaCha20-Poly1305.",
                    );
                }
            }
            ("init", "Cipher")
                if nodes.len() >= 3 && self.text(nodes[0]).ends_with("ENCRYPT_MODE") =>
            {
                let spec = self.given_value(nodes[2]);
                let bytes = spec
                    .child_by_field_name("type")
                    .and_then(|t| match simple_type_name(self.text(t)).as_str() {
                        "IvParameterSpec" => Some(0),
                        "GCMParameterSpec" => Some(1),
                        _ => None,
                    })
                    .and_then(|at| spec.child_by_field_name("arguments")?.named_child(at));
                if bytes.is_some_and(|b| self.is_fixed_bytes(b)) {
                    self.report(
                        line,
                        "CWE-329",
                        "otto.verifier.java.fixed-iv",
                        "Data is encrypted with a fixed IV. Use a new random IV for every message.",
                    );
                }
            }
            ("init", "SSLContext") if nodes.len() == 3 => {
                if self.trusts_every_certificate(nodes[1]) && !self.is_opt_in(list) {
                    self.report(
                        line,
                        "CWE-295",
                        "otto.verifier.java.trust-all-certificates",
                        "TLS uses a trust manager that accepts every certificate.",
                    );
                }
            }
            (
                "setDefaultHostnameVerifier"
                | "setHostnameVerifier"
                | "setSSLHostnameVerifier"
                | "hostnameVerifier",
                _,
            ) if nodes.len() == 1 => {
                if self.accepts_every_host(nodes[0]) && !self.is_opt_in(list) {
                    self.report(
                        line,
                        "CWE-295",
                        "otto.verifier.java.any-hostname",
                        "TLS uses a hostname verifier that accepts every host.",
                    );
                }
            }
            ("parse", _)
                if nodes.len() == 1
                    && (self.source.contains("setSigningKey(")
                        || self.source.contains("verifyWith(")) =>
            {
                let Some(object) = object else {
                    return;
                };
                let parser = self.text(self.given_value(object));
                let is_cast = list
                    .parent()
                    .and_then(|c| c.parent())
                    .is_some_and(|p| p.kind() == "cast_expression");
                if !is_cast
                    && (parser.contains("setSigningKey(") || parser.contains("verifyWith("))
                    && (parser.contains("Jwts.parser") || parser.contains("new DefaultJwtParser("))
                {
                    self.report(
                        line,
                        "CWE-347",
                        "otto.verifier.java.jwt-unsigned-accepted",
                        "parse() accepts tokens without a signature. Use parseClaimsJws() / parseSignedClaims().",
                    );
                }
            }
            ("decode", _)
                if nodes.len() == 1
                    && object.is_some_and(|o| {
                        matches!(self.text(o).trim(), "JWT" | "com.auth0.jwt.JWT")
                    })
                    && !self.source.contains(".verify(")
                    && !self.source.contains("JWTVerifier") =>
            {
                self.report(
                    line,
                    "CWE-347",
                    "otto.verifier.java.jwt-unverified-decode",
                    "JWT.decode() parses JWT claims without verifying the signature. Use JWT.require(alg).build().verify(token).",
                );
            }
            ("addCookie", _) if nodes.len() == 1 => self.check_cookie_flags(line, nodes[0]),
            ("csrf" | "disable", _) => self.check_csrf_off(method, list),
            _ => {
                self.check_mail_identity(line, method, args);
                self.check_password(line, class, method, object, &nodes, args);
                self.check_format_call(line, class, method, recv_val, object, &nodes, args);
                self.check_regex(line, class, method, recv_val, &nodes, args, env);
            }
        }
    }

    /// Mail sent over TLS with a library that accepts the certificate of any host unless it is told
    /// to compare the name. Jakarta Mail 2 compares it by default. One report per method is enough.
    fn check_mail_identity(&mut self, line: u64, method: &str, args: &[AbstractValue]) {
        let is_on = |value: &AbstractValue| match value {
            AbstractValue::ConstBool(on) => *on,
            AbstractValue::ConstStr(text) => text == "true",
            _ => false,
        };
        let turns_tls_on = match (method, args) {
            (
                "setSSLOnConnect"
                | "setStartTLSEnabled"
                | "setStartTLSRequired"
                | "setSSL"
                | "setTLS",
                [on],
            ) => is_on(on) && self.source.contains("org.apache.commons.mail."),
            ("put" | "setProperty", [AbstractValue::ConstStr(key), on]) => {
                is_on(on)
                    && key.starts_with("mail.smtp")
                    && [".ssl.enable", ".starttls.enable", ".starttls.required"]
                        .iter()
                        .any(|end| key.ends_with(end))
                    && self.source.contains("javax.mail.")
            }
            _ => false,
        };
        let is_known = self
            .analysis
            .detected_sinks
            .iter()
            .any(|sink| sink.cwe == "CWE-297");
        if turns_tls_on
            && !is_known
            && !self
                .source
                .to_ascii_lowercase()
                .contains("checkserveridentity")
        {
            self.report(
                line,
                "CWE-297",
                "otto.verifier.java.mail-host-not-checked",
                "Mail goes out over TLS, but nobody checks the host name in the certificate.",
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn check_regex(
        &mut self,
        line: u64,
        class: &str,
        method: &str,
        recv_val: &AbstractValue,
        nodes: &[Node<'a>],
        args: &[AbstractValue],
        env: &Env,
    ) {
        let on_text = class == "String" || matches!(recv_val, AbstractValue::ConstStr(_));
        let at = match (class, method, args.len()) {
            ("Pattern", "compile" | "matches", 1 | 2) => 0,
            (_, "matches" | "split", 1) | (_, "split" | "replaceAll" | "replaceFirst", 2)
                if on_text =>
            {
                0
            }
            (
                "RegExUtils",
                "removeAll" | "removeFirst" | "removePattern" | "replaceAll" | "replaceFirst"
                | "replacePattern",
                2 | 3,
            ) => 1,
            _ => return,
        };
        let is_literal = nodes
            .get(1)
            .is_some_and(|flags| self.text(*flags).contains("LITERAL"));
        // `replaceFirst(text, pattern, …)` with a compiled pattern: `compile` was the place to check.
        let is_compiled = nodes[at].kind() == "identifier"
            && env.var_types.get(self.text(nodes[at])).map(String::as_str) == Some("Pattern");
        if args[at].is_tainted_for(CWE_MASK_REGEX)
            && !is_literal
            && !is_compiled
            && !self.reads_own_lines()
        {
            self.report(
                line,
                "CWE-1333",
                "otto.verifier.java.regex-injection",
                "A regular expression from the request can hang the server. Use Pattern.quote().",
            );
        }
    }

    /// The file reads text line by line and has nothing to do with requests: its patterns come from
    /// files that belong to the program.
    fn reads_own_lines(&self) -> bool {
        const FROM_OUTSIDE: &[&str] = &[
            "netty.",
            "@GetMapping",
            "@Path",
            "@PostMapping",
            "@QueryParam",
            "Datagram",
            "Exchange",
            "HttpClient",
            "Multipart",
            "Request",
            "RoutingContext",
            "Socket",
            "URLConnection",
        ];
        let has = |words: &[&str]| words.iter().any(|word| self.source.contains(word));
        has(&[".nextLine()", ".readLine()"]) && !has(FROM_OUTSIDE)
    }

    pub(super) fn check_config_constructor(
        &mut self,
        line: u64,
        class: &str,
        arg_list: Option<Node<'a>>,
        args: &[AbstractValue],
    ) {
        let short = match (class, args.first()) {
            (
                "RSAKeyGenParameterSpec" | "DSAGenParameterSpec" | "DHGenParameterSpec",
                Some(AbstractValue::ConstInt(size)),
            ) => *size < 2048,
            ("ECGenParameterSpec", Some(AbstractValue::ConstStr(curve))) => {
                curve_size(curve).is_some_and(|size| size < 224)
            }
            _ => false,
        };
        if short {
            self.report_short_key(line);
        }
        if matches!(class, "PBEKeySpec" | "PBEParameterSpec") {
            let nodes = arg_list.map(statements).unwrap_or_default();
            let (salt_idx, iter_idx) = if class == "PBEKeySpec" {
                (1usize, 2usize)
            } else {
                (0usize, 1usize)
            };
            if let Some(&salt_node) = nodes.get(salt_idx) {
                if self.is_fixed_bytes(salt_node) {
                    self.report(
                        line,
                        "CWE-759",
                        "otto.verifier.java.static-pbe-salt",
                        "Password-based encryption uses a hardcoded salt. Generate a unique random salt with SecureRandom.",
                    );
                }
            }
            let iters = match args.get(iter_idx) {
                Some(AbstractValue::ConstInt(n)) => Some(*n),
                _ => nodes.get(iter_idx).and_then(|&n| {
                    self.text(self.given_value(n))
                        .trim()
                        .replace('_', "")
                        .parse::<i64>()
                        .ok()
                }),
            };
            if iters.is_some_and(|n| n > 0 && n < 10_000) {
                self.report(
                    line,
                    "CWE-916",
                    "otto.verifier.java.weak-pbe-iterations",
                    "Password-based key derivation uses fewer than 10,000 iterations. Use at least 100,000 iterations.",
                );
            }
        }
        if class == "Random" && is_security_random_context(&self.method_name) {
            self.analysis.detected_sinks.push(SinkObservation {
                line,
                cwe: "CWE-330",
                rule_id: "otto.verifier.java.weak-random",
                message:
                    "Predictable java.util.Random used in a security-sensitive generator; use SecureRandom.",
            });
        }
    }

    fn report_short_key(&mut self, line: u64) {
        self.report(
            line,
            "CWE-326",
            "otto.verifier.java.short-key",
            "The key is too short to resist attack. Use RSA 2048, EC 256 or AES 128 bits or more.",
        );
    }
}

/// Element of a fixed Java byte/int array initializer, including `(byte) 0xA9` casts.
fn is_fixed_array_element(node: Node<'_>) -> bool {
    match node.kind() {
        k if k.ends_with("literal") => true,
        "unary_expression" | "parenthesized_expression" => {
            node.named_child(0).is_some_and(is_fixed_array_element)
        }
        "cast_expression" => node
            .child_by_field_name("value")
            .is_some_and(is_fixed_array_element),
        _ => false,
    }
}

fn is_security_random_context(method_name: &str) -> bool {
    let lower = method_name.to_ascii_lowercase();
    [
        "salt",
        "token",
        "secret",
        "password",
        "passwd",
        "nonce",
        "otp",
        "session",
        "csrf",
        "auth",
        "pin",
        "cipher",
        "crypt",
        "cookie",
        "rememberme",
        "apikey",
        "api_key",
        "secretkey",
        "privatekey",
        "signingkey",
        "sessionkey",
        "authkey",
        "aeskey",
        "hmackey",
        "encryptkey",
        "masterkey",
        "accesskey",
        "keygen",
        "generatekey",
        "captcha",
        "invite",
        "reset",
        "verify",
        "challenge",
        "signature",
        "hmac",
        "credential",
        "bearer",
        "jwt",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
}
