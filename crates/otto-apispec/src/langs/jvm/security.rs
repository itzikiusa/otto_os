//! Spring Security: the rules of a filter chain and the kinds of login it takes.

use crate::langs::oo::common::*;
use crate::langs::oo::eval::{CallIn, Frame, Sym, Val, Vm};
use crate::langs::oo::ir::Type;
use crate::langs::oo::routes::{Dialect, Kept, Login, Rule, Web};
use crate::model::Scheme;

const HTTP: &str = "security.http";
const RULES: &str = "security.rules";
const MATCH: &str = "security.match";
/// One login method that is being set up, which may be switched off again.
const METHOD: &str = "security.method";
const IGNORE: &str = "security.ignore";

pub(crate) struct Security;

impl Dialect for Security {
    fn packages(&self) -> &[&str] {
        &["org.springframework.security"]
    }

    fn triggers(&self) -> &[&str] {
        &[
            "authorizeHttpRequests",
            "authorizeRequests",
            "authorizeExchange",
            "securityMatcher",
            "securityMatchers",
            "httpBasic",
            "oauth2ResourceServer",
            "ignoring",
        ]
    }

    fn given(&self, w: &mut Web<'_>, ty: &Type, _injected: bool) -> Option<Val> {
        match ty.simple() {
            "HttpSecurity" | "ServerHttpSecurity" => {
                let k = w.keep(Kept::default());
                Some(Val::Host(HTTP, k))
            }
            "WebSecurity" => Some(Val::Host(IGNORE, 0)),
            _ => None,
        }
    }

    fn call(&self, w: &mut Web<'_>, vm: &Vm<'_>, frame: &Frame, c: &CallIn<'_>) -> Option<Val> {
        // Kotlin: `http { ... }` on the injected value.
        if c.recv.is_none() && c.name == "http" {
            if let Some(on @ Val::Host(HTTP, _)) = frame.env.get("http") {
                vm.invoke_on(w, c.last()?, on.clone(), Vec::new());
                return Some(on);
            }
        }
        let (kind, k) = target(frame, c)?;
        match kind {
            HTTP => http(w, vm, c, k),
            RULES => rules(w, c, k),
            MATCH => decide(w, c, k),
            METHOD => method(w, c, k),
            IGNORE => {
                if c.name.ends_with("atchers") {
                    let (_, paths, _) = patterns(c);
                    if !paths.is_empty() {
                        let list = usize::MAX - w.rules.len();
                        let rule = Rule {
                            list,
                            methods: Vec::new(),
                            paths: paths.clone(),
                            within: paths,
                            login: Login::Open,
                        };
                        w.rules.insert(0, rule);
                    }
                }
                Some(Val::Host(IGNORE, 0))
            }
            _ => None,
        }
    }
}

fn http(w: &mut Web<'_>, vm: &Vm<'_>, c: &CallIn<'_>, k: usize) -> Option<Val> {
    let me = Val::Host(HTTP, k);
    let block = c.last().filter(|v| v.is_fn() || matches!(v, Val::Sym(_)));
    match c.name {
        "authorizeHttpRequests" | "authorizeRequests" | "authorizeExchange" => {
            let on = Val::Host(RULES, k);
            let Some(block) = block else { return Some(on) };
            vm.invoke_on(w, block, on.clone(), vec![(None, on)]);
        }
        "securityMatcher" | "securityMatchers" | "antMatcher" | "mvcMatcher"
        | "requestMatchers" => {
            let (_, mut paths, _) = patterns(c);
            if let Some(block) = block.filter(|v| v.is_fn()) {
                // `securityMatchers(m -> m.requestMatchers("/api/**"))`
                let on = Val::Host(HTTP, k);
                vm.invoke_on(w, block, on.clone(), vec![(None, on)]);
            }
            w.kept[k].paths.append(&mut paths);
            let within = w.kept[k].paths.clone();
            for rule in w.rules.iter_mut().filter(|r| r.list == k) {
                rule.within.clone_from(&within);
            }
        }
        "httpBasic" => return Some(login_method(w, vm, c, k, Some(Scheme::Basic))),
        "formLogin" | "oauth2Login" | "saml2Login" | "rememberMe" => {
            let cookie = Scheme::Cookie("JSESSIONID".to_owned());
            return Some(login_method(w, vm, c, k, Some(cookie)));
        }
        "oauth2ResourceServer" => return Some(login_method(w, vm, c, k, Some(Scheme::Bearer))),
        "addFilterBefore" | "addFilterAfter" | "addFilterAt" | "addFilter" => {
            for scheme in filter_schemes(w, vm, c.arg(0)?) {
                add_scheme(w, k, scheme);
            }
        }
        // Everything else is set up in a lambda of its own or in the same chain.
        "authorize" => return None,
        _ => {}
    }
    Some(me)
}

/// How a filter of the program tells who is calling.
fn filter_schemes(w: &mut Web<'_>, vm: &Vm<'_>, filter: &Val) -> Vec<Scheme> {
    let Some(ty) = vm.type_of(filter) else {
        return Vec::new();
    };
    let found = [
        "doFilterInternal",
        "doFilter",
        "filter",
        "attemptAuthentication",
    ]
    .iter()
    .find_map(|n| vm.prog.find_method(&ty, n, 3));
    let Some((func, _)) = found.filter(|(f, _)| f.body.is_some()) else {
        return Vec::new();
    };
    let mut args = Vec::new();
    if let Some(scope) = vm.prog.func_scope(&func) {
        for p in &func.params {
            let ty = p.ty.as_ref().map(|t| vm.prog.resolve(t, &scope, &[]));
            args.push((None, ty.map_or(Val::Unknown, |t| vm.instance(w, &t))));
        }
    }
    let (reading, _) = w.handle_method(vm, &func, filter.clone(), args);
    reading.login().1
}

fn add_scheme(w: &mut Web<'_>, k: usize, scheme: Scheme) {
    match &mut w.kept[k].login {
        Some(Login::Need(list)) => {
            if !list.contains(&scheme) {
                list.push(scheme);
            }
        }
        other => *other = Some(Login::Need(vec![scheme])),
    }
}

fn login_method(
    w: &mut Web<'_>,
    vm: &Vm<'_>,
    c: &CallIn<'_>,
    k: usize,
    scheme: Option<Scheme>,
) -> Val {
    let m = w.keep(Kept {
        node: k,
        ..Kept::default()
    });
    let on = Val::Host(METHOD, m);
    if let Some(block) = c.last() {
        if matches!(block, Val::Sym(s) if s.name == "disable") {
            return Val::Host(HTTP, k);
        }
        vm.invoke_on(w, block, on.clone(), vec![(None, on.clone())]);
        if w.kept[m].flag {
            return Val::Host(HTTP, k);
        }
    }
    if let Some(scheme) = scheme {
        w.kept[m].login = Some(Login::Need(vec![scheme.clone()]));
        add_scheme(w, k, scheme);
    }
    if c.args.is_empty() {
        on
    } else {
        Val::Host(HTTP, k)
    }
}

fn method(w: &mut Web<'_>, c: &CallIn<'_>, m: usize) -> Option<Val> {
    let k = w.kept[m].node;
    match c.name {
        "disable" => {
            w.kept[m].flag = true;
            let off = w.kept[m].login.take();
            if let (Some(Login::Need(off)), Some(Login::Need(list))) = (off, &mut w.kept[k].login) {
                list.retain(|s| !off.contains(s));
            }
            Some(Val::Host(HTTP, k))
        }
        "and" => Some(Val::Host(HTTP, k)),
        // `oauth2ResourceServer().jwt()`, `formLogin().loginPage("/x").permitAll()`
        _ if c.recv.is_some() => Some(Val::Host(METHOD, m)),
        _ => Some(Val::Null),
    }
}

/// The method, the path patterns and whether something was left out.
fn patterns(c: &CallIn<'_>) -> (Option<String>, Vec<String>, bool) {
    let mut method = None;
    let mut paths = Vec::new();
    let mut unclear = false;
    for v in c.args.iter().flat_map(|(_, v)| v.items()) {
        match &v {
            Val::Str(s) => paths.push(s.clone()),
            Val::Fn(_) | Val::Null => {}
            Val::Sym(s) => {
                if let Some(m) = method_of(&v).filter(|_| !s.is_call) {
                    method = Some(m);
                } else if !matcher(s, &mut method, &mut paths) {
                    unclear = true;
                }
            }
            _ => unclear = true,
        }
    }
    (method, paths, unclear)
}

/// `new AntPathRequestMatcher("/x/**", "GET")`, `mvc.pattern(GET, "/x")`.
fn matcher(s: &Sym, method: &mut Option<String>, paths: &mut Vec<String>) -> bool {
    let before = paths.len();
    for (_, v) in &s.args {
        match v {
            Val::Str(p) if p.starts_with('/') || p.starts_with('*') => paths.push(p.clone()),
            v => {
                if let Some(m) = method_of(v) {
                    *method = Some(m);
                }
            }
        }
    }
    paths.len() > before
}

fn rules(w: &mut Web<'_>, c: &CallIn<'_>, k: usize) -> Option<Val> {
    let add = |w: &mut Web<'_>, paths: Vec<String>, methods: Vec<String>, flag: bool| {
        let kept = Kept {
            node: k,
            paths,
            methods,
            flag,
            ..Kept::default()
        };
        Val::Host(MATCH, w.keep(kept))
    };
    Some(match c.name {
        "requestMatchers" | "antMatchers" | "mvcMatchers" | "pathMatchers" | "matchers" => {
            let (method, paths, unclear) = patterns(c);
            let nothing = paths.is_empty() && method.is_none();
            add(w, paths, method.into_iter().collect(), unclear || nothing)
        }
        "regexMatchers" => {
            let (method, paths, _) = patterns(c);
            let plain: Vec<String> = paths.iter().filter_map(|p| regex_path(p)).collect();
            let unclear = plain.len() < paths.len();
            add(w, plain, method.into_iter().collect(), unclear)
        }
        "anyRequest" | "anyExchange" => add(w, Vec::new(), Vec::new(), false),
        "dispatcherTypeMatchers" | "shouldFilterAllDispatcherTypes" => {
            add(w, Vec::new(), Vec::new(), true)
        }
        // Kotlin: `authorize("/x/**", hasRole("ADMIN"))`
        "authorize" => {
            let (last, rest) = c.args.split_last()?;
            let name = match &last.1 {
                Val::Sym(s) => s.name.clone(),
                _ => String::new(),
            };
            let rest = rest.to_vec();
            let any = matches!(rest.first(), Some((_, Val::Sym(s))) if s.name == "anyRequest");
            let inner = CallIn {
                recv: None,
                name: "requestMatchers",
                types: &[],
                args: &rest,
                line: c.line,
            };
            let (method, paths, unclear) = patterns(&inner);
            let unclear = !any && !rest.is_empty() && (unclear || paths.is_empty());
            let on = add(w, paths, method.into_iter().collect(), unclear);
            if let Val::Host(_, m) = on {
                push(w, m, login_named(&name));
            }
            Val::Null
        }
        "and" => Val::Host(HTTP, k),
        "permitAll" | "authenticated" | "denyAll" | "hasRole" | "hasAuthority" | "hasAnyRole"
        | "hasAnyAuthority" => return None,
        _ => Val::Host(RULES, k),
    })
}

fn login_named(name: &str) -> Login {
    match name {
        "permitAll" | "anonymous" | "isAnonymous" => Login::Open,
        _ => Login::Need(Vec::new()),
    }
}

fn decide(w: &mut Web<'_>, c: &CallIn<'_>, m: usize) -> Option<Val> {
    let k = w.kept[m].node;
    if c.name == "not" {
        return Some(Val::Host(MATCH, m));
    }
    let login = match c.str(0) {
        Some(rule) if c.name == "access" && rule.contains("permitAll") => Login::Open,
        _ => login_named(c.name),
    };
    push(w, m, login);
    Some(Val::Host(RULES, k))
}

fn push(w: &mut Web<'_>, m: usize, login: Login) {
    let kept = w.kept[m].clone();
    // A matcher that could not be read decides about requests nobody can name.
    if kept.flag && kept.paths.is_empty() {
        return;
    }
    let rule = Rule {
        list: kept.node,
        methods: kept.methods,
        paths: kept.paths,
        within: w.kept[kept.node].paths.clone(),
        login,
    };
    w.rules.push(rule);
}

/// After all chains were read: narrower ones come first, and a rule that asks
/// for a login names the kinds its chain takes.
pub(crate) fn settle(w: &mut Web<'_>) {
    w.rules.sort_by_key(|r| r.within.is_empty());
    for i in 0..w.rules.len() {
        let list = w.rules[i].list;
        let Some(Login::Need(known)) = w.kept.get(list).and_then(|k| k.login.clone()) else {
            continue;
        };
        for scheme in &known {
            if !w.schemes.contains(scheme) {
                w.schemes.push(scheme.clone());
            }
        }
        if w.rules[i].login == Login::Need(Vec::new()) {
            w.rules[i].login = Login::Need(known);
        }
    }
}
