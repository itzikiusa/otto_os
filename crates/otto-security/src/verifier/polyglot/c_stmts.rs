//! C / C++ statements with several ways through, names that stand for another variable, and
//! Windows CryptoAPI calls.

use super::*;

/// `CryptCreateHash` algorithms.
const WEAK_HASH_IDS: &[&str] = &[
    "CALG_MD2",
    "CALG_MD4",
    "CALG_MD5",
    "CALG_SHA",
    "CALG_SHA1",
    "BCRYPT_MD2_ALGORITHM",
    "BCRYPT_MD4_ALGORITHM",
    "BCRYPT_MD5_ALGORITHM",
    "BCRYPT_SHA1_ALGORITHM",
];

/// `CryptDeriveKey` / `CryptGenKey` algorithms.
const WEAK_CIPHER_IDS: &[&str] = &[
    "CALG_DES",
    "CALG_3DES",
    "CALG_3DES_112",
    "CALG_DESX",
    "CALG_RC2",
    "CALG_RC4",
    "CALG_RC5",
    "BCRYPT_DES_ALGORITHM",
    "BCRYPT_3DES_ALGORITHM",
    "BCRYPT_3DES_112_ALGORITHM",
    "BCRYPT_DESX_ALGORITHM",
    "BCRYPT_RC2_ALGORITHM",
    "BCRYPT_RC4_ALGORITHM",
];

/// Position of the key in calls that set one.
fn key_position(name: &str) -> Option<usize> {
    Some(match name {
        "AES_set_encrypt_key" | "AES_set_decrypt_key" => 0,
        "RC4_set_key" | "EVP_EncryptInit" | "EVP_DecryptInit" => 2,
        "EVP_EncryptInit_ex" | "EVP_DecryptInit_ex" | "EVP_CipherInit_ex" => 3,
        _ => return None,
    })
}

/// The arms of a `switch` in order, also those inside `#if`.
pub(super) fn switch_arms(body: Node<'_>) -> Vec<Node<'_>> {
    let mut arms = Vec::new();
    let mut stack = vec![body];
    while let Some(node) = stack.pop() {
        if node.kind() == "case_statement" {
            arms.push(node);
        } else if node == body || node.kind().starts_with("preproc_") {
            let children: Vec<Node<'_>> = node.named_children(&mut node.walk()).collect();
            stack.extend(children.into_iter().rev());
        }
    }
    arms
}

impl<'a> PolyEvaluator<'a> {
    /// `switch` with fall-through. A constant value enters at its own label.
    pub(super) fn exec_c_switch(&mut self, node: Node<'a>, env: &mut Env) {
        let value = node
            .child_by_field_name("condition")
            .map_or(AbstractValue::Unknown, |c| self.eval_expr(c, env));
        let Some(body) = node.child_by_field_name("body") else {
            return;
        };
        let arms = switch_arms(body);
        let label = |arm: &Node<'a>| arm.child_by_field_name("value");
        let default = arms.iter().position(|a| label(a).is_none());
        let numbers: Option<Vec<i64>> = arms
            .iter()
            .filter_map(label)
            .map(|l| parse_java_int(self.text(l)))
            .collect();
        let entry = match (value.as_const_int(), numbers) {
            (Some(n), Some(_)) => {
                let own = arms.iter().position(|a| {
                    label(a).is_some_and(|l| parse_java_int(self.text(l)) == Some(n))
                });
                match own.or(default) {
                    Some(i) => Some(i),
                    None => return,
                }
            }
            _ => None,
        };
        self.analysis.incomplete = true;
        let before = env.clone();
        let mut falls: Option<Env> = None;
        let mut after = (entry.is_none() && default.is_none()).then(|| before.clone());
        self.cs.jumps.push(None);
        for (i, arm) in arms.iter().enumerate() {
            let entered = entry.is_none_or(|e| e == i);
            let mut own = match (falls.take(), entered) {
                (Some(f), true) => f.join(&before),
                (Some(f), false) => f,
                (None, true) => before.clone(),
                (None, false) => continue,
            };
            let mut act = FlowAction::Continue;
            let skip = label(arm).map(|l| l.id());
            for ch in arm.named_children(&mut arm.walk()) {
                if Some(ch.id()) == skip {
                    continue;
                }
                act = self.exec_stmt(ch, &mut own);
                if act != FlowAction::Continue {
                    break;
                }
            }
            if act == FlowAction::Continue {
                falls = Some(own);
            }
        }
        let jumped = self.cs.jumps.pop().flatten();
        for end in [falls, jumped].into_iter().flatten() {
            after = Some(after.map_or_else(|| end.clone(), |a| a.join(&end)));
        }
        if let Some(after) = after {
            *env = after;
        }
    }

    /// `#ifdef` inside a function: either side may be the one that is compiled.
    pub(super) fn exec_c_preproc(&mut self, node: Node<'a>, env: &mut Env) {
        self.analysis.incomplete = true;
        let other = node.child_by_field_name("alternative");
        let skip = ["name", "condition", "alternative"]
            .map(|f| node.child_by_field_name(f).map_or(usize::MAX, |n| n.id()));
        let mut without = env.clone();
        for ch in node.named_children(&mut node.walk()) {
            if !skip.contains(&ch.id()) && self.exec_stmt(ch, env) != FlowAction::Continue {
                break;
            }
        }
        if let Some(other) = other {
            self.exec_c_preproc(other, &mut without);
        }
        *env = env.join(&without);
    }

    /// `char *&ref = data`, `void (*run)(char *) = start`: another name for something.
    pub(super) fn note_c_other_name(
        &mut self,
        declarator: Node<'a>,
        value: Option<Node<'a>>,
        env: &mut Env,
    ) {
        let Some(name) = extract_c_declarator_ident(declarator, self.source.as_bytes()) else {
            return;
        };
        // An inner variable of the same name: pointers still mean the outer one.
        if let Some(outer) = env.vars.get(&name).cloned() {
            let hidden = format!("{name}#outer");
            for target in self.c.other_names.values_mut().filter(|t| **t == name) {
                target.clone_from(&hidden);
                self.analysis.incomplete = true;
                env.vars.insert(hidden.clone(), outer.clone());
            }
        }
        self.c.other_names.remove(&name);
        self.c.other_names.remove(&format!("*{name}"));
        let Some(value) = value.map(|v| self.text(v)) else {
            return;
        };
        let taken = value.starts_with('&');
        let value = value.trim_start_matches('&').trim();
        let function = self.file_ctx.defined_fns.contains(value);
        let mut inner = declarator;
        let mut reference = false;
        while let Some(d) = inner
            .child_by_field_name("declarator")
            .or_else(|| inner.named_child(0))
        {
            reference |= inner.kind() == "reference_declarator";
            inner = d;
        }
        if (reference || function) && is_plain_ident(value) && value != name {
            self.c.other_names.insert(name, value.to_owned());
            return;
        }
        // `char **where = &data`: `*where` is `data`.
        let to_pointer = declarator.kind() == "pointer_declarator"
            && declarator
                .child_by_field_name("declarator")
                .is_some_and(|d| d.kind() == "pointer_declarator");
        let starred = format!("*{name}");
        if to_pointer && taken && is_plain_ident(value) {
            self.c.other_names.insert(starred, value.to_owned());
        }
    }

    /// `do { .. } while (0)` is a block that `break` leaves.
    pub(super) fn exec_c_block_loop(
        &mut self,
        node: Node<'a>,
        env: &mut Env,
    ) -> Option<FlowAction> {
        let cond = node.child_by_field_name("condition")?;
        let cond = self.text(cond).trim_matches(['(', ')', ' ']);
        if node.kind() != "do_statement" || !matches!(cond, "0" | "false" | "FALSE") {
            return None;
        }
        let body = node.child_by_field_name("body")?;
        self.analysis.incomplete = true;
        self.cs.jumps.push(None);
        let act = self.exec_stmt(body, env);
        let jumped = self.cs.jumps.pop().flatten();
        Some(match (act, jumped) {
            (FlowAction::Continue, Some(jumped)) => {
                *env = env.join(&jumped);
                FlowAction::Continue
            }
            (_, Some(jumped)) => {
                *env = jumped;
                FlowAction::Continue
            }
            (act, None) => act,
        })
    }

    /// `*where` for a `char **where = &data`.
    pub(super) fn c_behind(&self, node: Node<'a>) -> Option<String> {
        if node.kind() != "pointer_expression" {
            return None;
        }
        let compact = self.text(node).replace(' ', "");
        self.c.other_names.get(&compact).cloned()
    }

    /// Writes through another name. The member of a `union` that is written changes what all others
    /// read.
    pub(super) fn c_store_other(
        &mut self,
        left: Node<'a>,
        value: &AbstractValue,
        env: &mut Env,
    ) -> bool {
        if let Some(target) = self.c_behind(left) {
            env.vars.insert(target, value.clone());
            return true;
        }
        if left.kind() != "field_expression" {
            return false;
        }
        let Some(object) = left.named_child(0).filter(|o| o.kind() == "identifier") else {
            return false;
        };
        let name = self.text(object);
        let is_union = self.var_types.get(name).is_some_and(|ty| {
            self.file_ctx
                .c
                .unions
                .contains(ty.trim_start_matches("union "))
        });
        if is_union {
            env.vars.insert(name.to_owned(), value.clone());
        }
        is_union
    }

    /// Weak algorithms and keys from the source in Windows CryptoAPI, CNG and OpenSSL calls.
    pub(super) fn check_c_crypto(
        &mut self,
        name: &str,
        args: &[AbstractValue],
        raw: &[&str],
        line: u64,
    ) {
        let id = |i: usize| raw.get(i).map_or("", |r| r.trim());
        // Two constants joined are `Clean`.
        let written = |i: usize| match args.get(i) {
            Some(AbstractValue::ConstStr(s)) => !s.is_empty(),
            Some(AbstractValue::Clean) => {
                let name = id(i).rsplit(')').next().unwrap_or("").trim();
                is_plain_ident(name) && !matches!(name, "NULL" | "nullptr")
            }
            _ => false,
        };
        let found = match name {
            "CryptCreateHash" | "BCryptOpenAlgorithmProvider" if WEAK_HASH_IDS.contains(&id(1)) => {
                (
                    "CWE-328",
                    "otto.verifier.c.weak-hash",
                    "Weak cryptographic hash (MD2/MD4/MD5/SHA-1) used.",
                )
            }
            "CryptDeriveKey" | "CryptGenKey" | "BCryptOpenAlgorithmProvider"
                if WEAK_CIPHER_IDS.contains(&id(1)) =>
            {
                (
                    "CWE-327",
                    "otto.verifier.c.weak-cipher",
                    "Weak cipher (DES/3DES/RC2/RC4/RC5) used.",
                )
            }
            // The hash becomes the key.
            "CryptHashData" if written(1) && self.fn_text.contains("CryptDeriveKey(") => (
                "CWE-321",
                "otto.verifier.c.hardcoded-key",
                "Encryption key is written in the source code.",
            ),
            _ if key_position(name).is_some_and(written) => (
                "CWE-321",
                "otto.verifier.c.hardcoded-key",
                "Encryption key is written in the source code.",
            ),
            _ => return,
        };
        self.analysis.detected_sinks.push(SinkObservation {
            line,
            cwe: found.0,
            rule_id: found.1,
            message: found.2,
        });
    }

    /// Flags weak PRNGs (`rand()`, `std::rand()`, `random()`, `std::mt19937`) when used to
    /// generate a security secret (token, key, nonce, salt, password, session ID, OTP).
    pub(super) fn check_c_weak_random(&mut self, fn_node: Node<'a>) {
        if !(self.fn_text.contains("rand(")
            || self.fn_text.contains("random(")
            || self.fn_text.contains("mt19937"))
        {
            return;
        }
        let is_secret = |s: &str| {
            let l = s.to_ascii_lowercase();
            let about = ["count", "len", "size", "index", "test", "mock", "dummy"]
                .iter()
                .any(|w| l.contains(w));
            !about
                && [
                    "token", "secret", "password", "passwd", "nonce", "salt", "otp", "api_key",
                    "apikey", "session", "csrf", "auth", "key", "pin",
                ]
                .iter()
                .any(|w| l.contains(w))
        };
        let fn_decl_name = fn_node
            .child_by_field_name("declarator")
            .and_then(|d| extract_c_declarator_ident(d, self.source.as_bytes()))
            .unwrap_or_default();
        let fn_is_secret = is_secret(&fn_decl_name);
        let mut stack = vec![fn_node];
        while let Some(node) = stack.pop() {
            let hit_line = match node.kind() {
                "call_expression" => {
                    let callee = node
                        .child_by_field_name("function")
                        .map_or("", |n| self.text(n).trim());
                    let weak = matches!(callee, "rand" | "std::rand" | "random");
                    weak.then(|| self.line_of(node))
                }
                "declaration" if self.lang == PolyLang::Cpp => {
                    let ty = node
                        .child_by_field_name("type")
                        .map_or("", |n| self.text(n));
                    ty.contains("mt19937").then(|| self.line_of(node))
                }
                _ => None,
            };
            if let Some(line) = hit_line {
                let var_is_secret = {
                    let mut found = false;
                    let mut at = Some(node);
                    while let Some(cur) = at {
                        if matches!(
                            cur.kind(),
                            "init_declarator" | "assignment_expression" | "declaration"
                        ) {
                            let target = cur
                                .child_by_field_name("declarator")
                                .or_else(|| cur.child_by_field_name("left"))
                                .map_or("", |n| self.text(n));
                            if is_secret(target) {
                                found = true;
                                break;
                            }
                        }
                        at = cur.parent().filter(|_| cur.id() != fn_node.id());
                    }
                    found
                };
                if (fn_is_secret || var_is_secret)
                    && !self
                        .analysis
                        .detected_sinks
                        .iter()
                        .any(|s| s.line == line && s.cwe == "CWE-338")
                {
                    self.analysis.detected_sinks.push(SinkObservation {
                        line,
                        cwe: "CWE-338",
                        rule_id: "otto.verifier.c.weak-random",
                        message: "Weak predictable PRNG (rand/mt19937) used for security-sensitive value; use CSPRNG (RAND_bytes/getrandom/arc4random).",
                    });
                }
            }
            stack.extend(node.named_children(&mut node.walk()));
        }
    }
}
