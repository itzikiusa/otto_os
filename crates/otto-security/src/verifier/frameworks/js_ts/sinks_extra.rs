//! Command execution, code/template/VM evaluation, filesystem/path traversal, weak cryptography,
//! deserialization, XML/XXE, XPath, and LDAP sinks for the JS / TS / Angular catalog.
//!
//! Soundness rules:
//! - `RegExp.prototype.exec` (`/re/.exec(s)`, `pattern.exec(s)`) is NEVER a command sink.
//! - Template engines check ONLY the template source (arg 0), never the auto-escaped data object.
//! - Playwright/Puppeteer `page.evaluate(fn, arg)` with a function literal is NEVER code injection.
//! - `js-yaml` v4 `yaml.load(str)` without an unsafe schema (`DEFAULT_FULL_SCHEMA`/`FULL_SCHEMA`)
//!   is safe and returns `None`.
//! - Weak cryptography (CWE-327/328) uses `MASK_NONE` (mask 0) and `Unconditional` scope.

use super::super::super::eval::{
    is_weak_hash_algorithm, AbstractValue, CWE_MASK_CMDI, CWE_MASK_CODE, CWE_MASK_DESER,
    CWE_MASK_LDAPI, CWE_MASK_PATH, CWE_MASK_XPATHI, CWE_MASK_XXE,
};
use super::super::{FrameworkSinkHit, SinkArgScope};
use super::callee::{
    arg_text, const_str, hit, is_function_literal, is_object_or_array_literal, squash_ws, Callee,
    MASK_NONE, RES_ROOTS,
};
use crate::verifier::frameworks::{is_fixed_shell_script, literal_text};

const CHILD_PROCESS_ROOTS: &[&str] = &[
    "child_process",
    "childProcess",
    "cp",
    "childprocess",
    "shell",
    "shelljs",
];

const FS_METHODS_ONE: &[&str] = &[
    "readFile",
    "readFileSync",
    "writeFile",
    "writeFileSync",
    "appendFile",
    "appendFileSync",
    "createReadStream",
    "createWriteStream",
    "unlink",
    "unlinkSync",
    "rm",
    "rmSync",
    "rmdir",
    "rmdirSync",
    "readdir",
    "readdirSync",
    "open",
    "openSync",
    "opendir",
    "truncate",
    "truncateSync",
    "mkdir",
    "mkdirSync",
    "readJson",
    "readJsonSync",
    "writeJson",
    "writeJsonSync",
    "outputFile",
    "outputFileSync",
    "outputJson",
    "outputJsonSync",
    "outputJSON",
    "outputJSONSync",
    "lutimes",
    "lutimesSync",
    "emptydir",
    "emptydirSync",
    "emptyDir",
    "emptyDirSync",
    "opendirSync",
    "openAsBlob",
    "statfs",
    "statfsSync",
    "remove",
    "removeSync",
];

const FS_METHODS_TWO: &[&str] = &[
    "copyFile",
    "copyFileSync",
    "cp",
    "cpSync",
    "rename",
    "renameSync",
    "copy",
    "copySync",
    "move",
    "moveSync",
    "symlink",
    "symlinkSync",
    "link",
    "linkSync",
];

/// Distinctive fs names that are also matched when imported bare (`import { readFile }`).
const FS_BARE_OK: &[&str] = &[
    "readFile",
    "readFileSync",
    "writeFile",
    "writeFileSync",
    "appendFile",
    "appendFileSync",
    "createReadStream",
    "createWriteStream",
    "unlink",
    "unlinkSync",
    "readdir",
    "readdirSync",
    "rmSync",
    "copyFile",
    "copyFileSync",
    "renameSync",
    "outputFile",
];

/// The items of the first inline array in `raw`, `None` where one is not a string literal.
fn array_literals(raw: &str) -> Vec<Option<String>> {
    let Some(at) = raw.find('[') else {
        return Vec::new();
    };
    let mut items = Vec::new();
    let mut item = String::new();
    let mut quote = None;
    let mut depth = 0usize;
    let mut chars = raw[at + 1..].chars();
    while let Some(c) = chars.next() {
        match (quote, c) {
            (Some(_), '\\') => {
                item.push(c);
                item.extend(chars.next());
                continue;
            }
            (Some(q), _) if q == c => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'' | '`') => quote = Some(c),
            (None, '[' | '(' | '{') => depth += 1,
            (None, ']') if depth == 0 => break,
            (None, ']' | ')' | '}') => depth = depth.saturating_sub(1),
            (None, ',') if depth == 0 => {
                items.push(literal_text(&item));
                item.clear();
                continue;
            }
            _ => {}
        }
        item.push(c);
    }
    if !item.trim().is_empty() {
        items.push(literal_text(&item));
    }
    items
}

/// `spawn("ls", [dir])`: a literal program gets its arguments as a list and no shell parses them,
/// so tainted arguments cannot inject a command. An options variable may turn a shell on.
pub(super) fn is_fixed_program_with_arg_list(
    c: &Callee,
    m: &str,
    args: &[AbstractValue],
    raw: &str,
) -> bool {
    if m == "fork" {
        // `fork('worker.js', [x], { env })` starts Node.js itself, never a shell.
        let own_program = raw.contains("execPath") || raw.contains("execArgv");
        return matches!(args.first(), Some(AbstractValue::ConstStr(_))) && !own_program;
    }
    if !matches!(m, "spawn" | "spawnSync" | "execFile" | "execFileSync") || c.root() == "Bun" {
        return false;
    }
    let Some(AbstractValue::ConstStr(program)) = args.first() else {
        return false;
    };
    let shell = matches!(
        program.rsplit('/').next(),
        Some("sh" | "bash" | "zsh" | "dash")
    );
    if shell {
        if !is_fixed_shell_script(&array_literals(raw)) {
            return false;
        }
    } else if super::super::runs_its_arguments(program) {
        return false;
    }
    let compact: String = raw.chars().filter(|ch| !ch.is_whitespace()).collect();
    let no_shell = match compact.split_once("shell:") {
        None => !compact.contains("shell"),
        Some((_, value)) => ["false", "null", "undefined", "''", "\"\""]
            .iter()
            .any(|off| value.starts_with(off)),
    };
    let last_arg = compact
        .trim_end_matches([')', ';'])
        .rsplit(',')
        .next()
        .unwrap_or("");
    let options_variable = args.len() > 2
        && last_arg
            .chars()
            .all(|ch| ch.is_alphanumeric() || matches!(ch, '_' | '$' | '.'));
    no_shell && !options_variable
}

/// CWE-78: child_process, execa, shelljs, zx, cross-spawn, Bun, Deno, ssh2.
/// Never `RegExp.exec`, `db.exec`, `qb.execute`.
pub(super) fn command_sink(c: &Callee, m: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.command-injection";
    let cp_receiver = c.root_in(CHILD_PROCESS_ROOTS)
        || c.lower.starts_with("require('child_process')")
        || c.lower.starts_with("require(\"child_process\")")
        || c.lower.starts_with("require('node:child_process')")
        || c.lower.starts_with("require(\"node:child_process\")");
    let recv_l = c.recv_lower();
    let ssh_receiver =
        !c.bare() && (recv_l.contains("ssh") || matches!(recv_l, "conn" | "connection"));
    match m {
        "exec" | "execSync" if c.bare() || (cp_receiver && c.n() == 2) => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted input reaches child_process shell execution.",
            SinkArgScope::Index(0),
        ),
        // `ssh2` `conn.exec(cmd, cb)` / `ssh.exec(cmd, cb)` executes remote shell commands.
        // node-ssh names it `ssh.execCommand(cmd)`.
        "exec" | "execCommand" if ssh_receiver => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted input reaches SSH remote command execution.",
            SinkArgScope::Index(0),
        ),
        // Check ALL args (executable + arg vector) so `spawnSync("sh", ["-c", tainted])` is never
        // refuted on its constant arg 0!
        "spawn" | "spawnSync" | "execFile" | "execFileSync" | "fork"
            if c.bare() || (cp_receiver && c.n() == 2) =>
        {
            hit(
                "CWE-78",
                CWE_MASK_CMDI,
                RULE,
                "Tainted executable or command arguments reach child_process spawn.",
                SinkArgScope::All,
            )
        }
        "execa" | "execaSync" | "execaCommand" | "execaCommandSync" if c.bare() => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted command or arguments reach execa.",
            SinkArgScope::All,
        ),
        "command" | "commandSync" | "$" if c.root() == "execa" => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted command string reaches execa.",
            SinkArgScope::All,
        ),
        // `cross-spawn`: `crossSpawn(cmd, args)` / `crossSpawn.sync(cmd, args)`.
        "crossSpawn" if c.bare() => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted command reaches cross-spawn.",
            SinkArgScope::All,
        ),
        "sync" if c.root() == "crossSpawn" => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted command reaches cross-spawn.sync.",
            SinkArgScope::All,
        ),
        // `zx`: `zx.$` / `zx.exec` (never bare `$`, which is jQuery!).
        "$" | "exec" if c.root() == "zx" => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted shell command reaches zx.",
            SinkArgScope::All,
        ),
        // Bun: `Bun.spawn`, `Bun.spawnSync`, `Bun.$`.
        "spawn" | "spawnSync" | "$" if c.root() == "Bun" => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted command reaches Bun process execution.",
            SinkArgScope::All,
        ),
        // Deno: `new Deno.Command(cmd, opts)`, `Deno.run({ cmd })`.
        "Command" | "run" if c.root() == "Deno" => hit(
            "CWE-78",
            CWE_MASK_CMDI,
            RULE,
            "Tainted command reaches Deno.Command/run.",
            SinkArgScope::All,
        ),
        _ => None,
    }
}

/// CWE-94: eval / Function / timers with string code / vm / vm2 / isolated-vm / dynamic require /
/// Playwright-Puppeteer string `evaluate` / server-side template injection (SSTI).
pub(super) fn code_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.code-injection";
    let global = c.bare() || (c.n() == 2 && c.root_in(&["window", "globalThis", "global", "self"]));
    let recv_l = c.recv_lower();
    let vm_receiver = c.root_in(&["vm", "vm2"])
        || c.lower.starts_with("require('vm')")
        || c.lower.starts_with("require(\"vm\")")
        || c.lower.starts_with("require('node:vm')")
        || c.lower.starts_with("require(\"node:vm\")");
    let code = |msg: &'static str, scope| hit("CWE-94", CWE_MASK_CODE, RULE, msg, scope);
    match m {
        "eval" if global => code("Tainted input reaches dynamic eval().", SinkArgScope::All),
        "Function" if global => code(
            "Tainted input reaches dynamic Function() constructor.",
            SinkArgScope::All,
        ),
        "setTimeout" | "setInterval" if global => {
            // Only string-literal / concatenated code: an identifier or `.bind(...)` callback
            // (`setTimeout(this.tick.bind(this, id), 50)`) is a function, not code.
            let first = arg_text(raw, 0)?;
            let stringy = first.starts_with(['\'', '"', '`']) || first.contains('+');
            if !stringy || is_function_literal(&first) || first.contains(".bind(") {
                return None;
            }
            code(
                "Tainted string evaluated as code by a timer.",
                SinkArgScope::Index(0),
            )
        }
        "require" | "import" if c.bare() => code(
            "Tainted module specifier reaches dynamic require/import.",
            SinkArgScope::Index(0),
        ),
        "runInContext" | "runInNewContext" | "runInThisContext" if c.bare() || vm_receiver => code(
            "Tainted code reaches Node.js vm execution.",
            SinkArgScope::Index(0),
        ),
        "compileFunction" if c.bare() || vm_receiver => code(
            "Tainted code or parameter names reach vm.compileFunction.",
            SinkArgScope::All,
        ),
        "Script" | "SourceTextModule" | "run"
            if (vm_receiver || c.root_in(&["VM", "NodeVM"])) && c.n() == 2 =>
        {
            code(
                "Tainted code reaches Node.js vm/vm2 execution.",
                SinkArgScope::Index(0),
            )
        }
        // `isolated-vm`: `isolate.compileScript(code)` / `compileModule(code)`.
        "compileScript" | "compileScriptSync" | "compileModule" | "compileModuleSync"
            if recv_l.contains("isolate") || c.root_in(&["ivm", "isolatedVm"]) =>
        {
            code(
                "Tainted code reaches isolated-vm script compilation.",
                SinkArgScope::Index(0),
            )
        }
        // Playwright / Puppeteer `page.evaluate(code)` / `evaluateOnNewDocument` / `addInitScript`:
        // static function literals `page.evaluate((x) => ..., tainted)` are safe data passing.
        "evaluate" | "evaluateOnNewDocument" | "addInitScript"
            if c.n() >= 2
                && (recv_l == "page"
                    || recv_l == "frame"
                    || recv_l.ends_with("page")
                    || recv_l.ends_with("frame")) =>
        {
            if arg_text(raw, 0).is_some_and(|a| is_function_literal(&a)) {
                return None;
            }
            code(
                "Tainted JavaScript string evaluated in Playwright/Puppeteer page.",
                SinkArgScope::Index(0),
            )
        }
        _ => template_source_sink(c, m, raw),
    }
}

/// Server-side template injection: the TEMPLATE SOURCE (arg 0) is checked, never the data /
/// context object (which these engines escape on `<%= %>` / `#{}` / `{{ }}`).
fn template_source_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    let recv_l = c.recv_lower();
    let engine = match (c.root(), m) {
        ("ejs", "render" | "compile") => true,
        ("pug" | "jade", "render" | "compile" | "compileClient") => true,
        ("Handlebars" | "handlebars" | "hbs", "compile" | "precompile") => true,
        ("nunjucks", "renderString" | "compile") => true,
        ("_" | "lodash" | "underscore", "template") => true,
        ("doT" | "dot", "template" | "compile") => true,
        ("eta", "compile" | "renderString" | "renderStringAsync") => true,
        ("swig", "render" | "compile") => true,
        ("marko" | "markoCompiler", "compile") => true,
        ("Twig" | "twig", "twig") => {
            squash_ws(raw).to_ascii_lowercase().contains("data:")
                || !is_object_or_array_literal(&arg_text(raw, 0).unwrap_or_default())
        }
        (_, "parseAndRender" | "parseAndRenderSync" | "parse") if recv_l.contains("liquid") => true,
        (_, "renderString" | "renderStringAsync") => c.n() == 2,
        // AdonisJS Edge `view.renderRaw(src)` / `edge.renderRaw(src)`.
        (_, "renderRaw" | "renderRawSync") => c.n() == 2,
        _ => false,
    };
    if !engine {
        return None;
    }
    hit(
        "CWE-94",
        CWE_MASK_CODE,
        "otto.verifier.js.template-injection",
        "Tainted template source compiled by a server-side template engine.",
        SinkArgScope::Index(0),
    )
}

/// CWE-22: fs / fs-extra / fs.promises, Express/Adonis `sendFile`/`download`/`render`,
/// Fastify `reply.sendFile`, EJS/Pug/Eta/LiquidJS/Twig/Swig/Marko template file loaders,
/// `@angular/ssr` `CommonEngine.render({ documentFilePath })`, Cloudflare R2 `env.BUCKET.*`,
/// Bun/Deno file APIs.
pub(super) fn path_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    const RULE: &str = "otto.verifier.js.path-traversal";
    let path = |msg: &'static str, scope| hit("CWE-22", CWE_MASK_PATH, RULE, msg, scope);
    let recv_l = c.recv_lower();
    let fs_receiver = c.root_in(&["fs", "fsp", "fsPromises", "fse", "fsExtra", "fs_extra"])
        || recv_l.contains("fs")
        || recv_l == "promises"
        || c.lower.starts_with("require('fs")
        || c.lower.starts_with("require(\"fs")
        || c.lower.starts_with("require('node:fs");
    let fs_ok = fs_receiver || (c.bare() && FS_BARE_OK.contains(&m));
    if fs_ok && FS_METHODS_ONE.contains(&m) {
        return path(
            "Tainted path reaches Node.js filesystem API.",
            SinkArgScope::Index(0),
        );
    }
    if fs_ok && FS_METHODS_TWO.contains(&m) {
        return path(
            "Tainted path reaches Node.js filesystem API.",
            SinkArgScope::FirstN(2),
        );
    }
    match m {
        // Express `send` blocks `..` escapes when a `root` option is supplied. `res.attachment(name)`
        // reads no file: it only puts the name in a header.
        "sendFile" | "download" if c.root_in(RES_ROOTS) => {
            if squash_ws(raw).contains("root:") {
                return None;
            }
            path(
                "Tainted path reaches Express/AdonisJS sendFile/download.",
                SinkArgScope::Index(0),
            )
        }
        // `@fastify/static` keeps the name inside its folder, which a second argument can change.
        "sendFile" | "download" if c.root() == "reply" => {
            arg_text(raw, 1)?;
            path(
                "Tainted folder reaches Fastify reply.sendFile.",
                SinkArgScope::Index(1),
            )
        }
        // `res.render(view, data)`: only the VIEW NAME is checked; `data` is auto-escaped.
        "render" if c.root_in(RES_ROOTS) && c.n() == 2 => path(
            "Tainted view name reaches Express res.render.",
            SinkArgScope::Index(0),
        ),
        // `@angular/ssr` `CommonEngine.render({ documentFilePath: tainted })`.
        "render"
            if recv_l.contains("commonengine") && squash_ws(raw).contains("documentFilePath") =>
        {
            path(
                "Tainted template file path reaches Angular SSR CommonEngine.render.",
                SinkArgScope::Index(0),
            )
        }
        // Template file loaders: EJS, Pug, Eta, LiquidJS, Twig, Swig, Marko.
        "renderFile" | "compileFile"
            if c.root_in(&["ejs", "pug", "jade", "Twig", "twig", "swig"]) =>
        {
            path(
                "Tainted template path reaches a template engine.",
                SinkArgScope::Index(0),
            )
        }
        "renderFile" | "renderFileSync" if recv_l.contains("liquid") => path(
            "Tainted template path reaches LiquidJS renderFile.",
            SinkArgScope::Index(0),
        ),
        "render" if c.root() == "eta" => path(
            "Tainted template path reaches Eta render.",
            SinkArgScope::Index(0),
        ),
        "load" if c.root() == "marko" => path(
            "Tainted template path reaches Marko load.",
            SinkArgScope::Index(0),
        ),
        // Cloudflare Workers R2 bucket object key traversal.
        "get" | "put" | "delete" | "head" if c.root() == "env" && recv_l.contains("bucket") => {
            path(
                "Tainted object key reaches Cloudflare Workers R2 bucket.",
                SinkArgScope::Index(0),
            )
        }
        "file" | "write" if c.root() == "Bun" => {
            path("Tainted path reaches Bun file API.", SinkArgScope::Index(0))
        }
        "readTextFile" | "readFile" | "writeTextFile" | "writeFile" | "remove" | "open"
        | "mkdir" | "rename" | "copyFile"
            if c.root() == "Deno" =>
        {
            path(
                "Tainted path reaches Deno file API.",
                SinkArgScope::Index(0),
            )
        }
        _ => None,
    }
}

/// CWE-328 / CWE-327: Node.js `crypto` and `crypto-js` weak hash and cipher algorithms.
pub(super) fn crypto_sink(
    c: &Callee,
    m: &str,
    args: &[AbstractValue],
    raw: &str,
) -> Option<FrameworkSinkHit> {
    if c.root_in(&["CryptoJS", "cryptoJs", "cryptoJS"]) {
        return cryptojs_sink(c, m, raw);
    }
    match m {
        "createHash" => {
            let alg = const_str(args.first())?;
            is_weak_hash_algorithm(alg).then_some(())?;
            hit(
                "CWE-328",
                MASK_NONE,
                "otto.verifier.js.weak-hash",
                "Weak cryptographic hash (MD5/SHA-1) passed to crypto.createHash.",
                SinkArgScope::Unconditional,
            )
        }
        "createCipher" | "createDecipher" => hit(
            "CWE-327",
            MASK_NONE,
            "otto.verifier.js.weak-cipher",
            "Deprecated crypto.createCipher (MD5 key derivation, no IV).",
            SinkArgScope::Unconditional,
        ),
        "createCipheriv" | "createDecipheriv" => {
            let alg = const_str(args.first())?.to_ascii_lowercase();
            let weak = alg.starts_with("des")
                || alg.starts_with("rc2")
                || alg.starts_with("rc4")
                || alg.starts_with("bf")
                || alg.starts_with("blowfish")
                || alg.ends_with("-ecb");
            weak.then_some(())?;
            hit(
                "CWE-327",
                MASK_NONE,
                "otto.verifier.js.weak-cipher",
                "Weak cipher algorithm or ECB mode passed to crypto.createCipheriv.",
                SinkArgScope::Unconditional,
            )
        }
        _ => None,
    }
}

fn cryptojs_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    if matches!(m, "MD5" | "SHA1" | "RIPEMD160") {
        return hit(
            "CWE-328",
            MASK_NONE,
            "otto.verifier.js.weak-hash",
            "Weak cryptographic hash (MD5/SHA-1/RIPEMD160) in crypto-js.",
            SinkArgScope::Unconditional,
        );
    }
    let weak_cipher = matches!(m, "DES" | "TripleDES" | "RC4" | "RC4Drop" | "Rabbit")
        || (matches!(m, "encrypt" | "decrypt")
            && matches!(c.recv(), "DES" | "TripleDES" | "RC4" | "RC4Drop" | "Rabbit"))
        || (matches!(m, "encrypt" | "decrypt")
            && c.recv() == "AES"
            && squash_ws(raw).contains("mode.ECB"));
    if weak_cipher {
        return hit(
            "CWE-327",
            MASK_NONE,
            "otto.verifier.js.weak-cipher",
            "Weak cipher algorithm or ECB mode in crypto-js.",
            SinkArgScope::Unconditional,
        );
    }
    None
}

/// Catastrophic backtracking (ReDoS, CWE-1333) detector for regex patterns. The exact test in
/// `regex_ambiguity` decides first; for syntax it does not model (such as named back-references),
/// this linear scan detects:
/// 1. Nested unbounded quantifiers: `(...+...)+`, `(...*...)+`, `(...+...)*`, `(...+...){n,}`
///    (correctly ignoring escaped metacharacters and `[...]` character classes).
/// 2. Overlapping alternation branches under an unbounded quantifier: `(a|aa)+`, `(\w|\w)*`.
pub(crate) fn has_nested_quantifier_redos(pattern: &str) -> bool {
    if let Some(ambiguous) = crate::verifier::regex_ambiguity::loops_are_ambiguous(pattern) {
        return ambiguous;
    }
    let bytes = pattern.as_bytes();
    let len = bytes.len();
    let mut i = 0usize;
    let mut in_char_class = false;
    // Stack of open groups: (start_byte_of_group_body, contains_unbounded_quantifier).
    let mut group_stack: Vec<(usize, bool)> = Vec::new();

    let parse_quantifier = |pos: usize| -> Option<(usize, bool)> {
        let &b = bytes.get(pos)?;
        match b {
            b'+' | b'*' => Some((pos + 1, true)),
            b'{' => {
                // Parse `{m}` or `{m,}` or `{m,n}`.
                let mut j = pos + 1;
                let m_start = j;
                while j < len && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if j == m_start {
                    return None;
                }
                let m: u32 = pattern[m_start..j].parse().unwrap_or(0);
                if bytes.get(j) == Some(&b'}') {
                    // Fixed `{m}` is unbounded-like for outer nesting only if m >= 10.
                    return Some((j + 1, m >= 10));
                }
                if bytes.get(j) != Some(&b',') {
                    return None;
                }
                j += 1;
                let n_start = j;
                while j < len && bytes[j].is_ascii_digit() {
                    j += 1;
                }
                if bytes.get(j) != Some(&b'}') {
                    return None;
                }
                let is_unbounded = j == n_start || {
                    let n: u32 = pattern[n_start..j].parse().unwrap_or(0);
                    n >= 10
                };
                Some((j + 1, is_unbounded))
            }
            _ => None,
        }
    };

    while i < len {
        let b = bytes[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_char_class {
            if b == b']' {
                in_char_class = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'[' => {
                in_char_class = true;
                i += 1;
            }
            b'(' => {
                // Skip optional group header `(?:`, `(?=`, `(?!`, `(?<=`, `(?<!`, `(?<name>`.
                let mut body_start = i + 1;
                if bytes.get(body_start) == Some(&b'?') {
                    body_start += 1;
                    if matches!(bytes.get(body_start), Some(b':' | b'=' | b'!')) {
                        body_start += 1;
                    } else if bytes.get(body_start) == Some(&b'<') {
                        body_start += 1;
                        if matches!(bytes.get(body_start), Some(b'=' | b'!')) {
                            body_start += 1;
                        } else {
                            while body_start < len && bytes[body_start] != b'>' {
                                body_start += 1;
                            }
                            if body_start < len {
                                body_start += 1;
                            }
                        }
                    }
                }
                group_stack.push((body_start, false));
                i = body_start;
            }
            b')' => {
                if let Some((body_start, inner_unbounded)) = group_stack.pop() {
                    let body = &pattern[body_start..i];
                    let after = i + 1;
                    if let Some((next_i, outer_unbounded)) = parse_quantifier(after) {
                        if outer_unbounded {
                            if inner_unbounded || has_overlapping_alternation(body) {
                                return true;
                            }
                            // Propagate unbounded quantifier up to any enclosing group.
                            if let Some(parent) = group_stack.last_mut() {
                                parent.1 = true;
                            }
                        }
                        i = next_i;
                        continue;
                    } else if inner_unbounded {
                        // Inner group had an unbounded quantifier; propagate to enclosing group.
                        if let Some(parent) = group_stack.last_mut() {
                            parent.1 = true;
                        }
                    }
                }
                i += 1;
            }
            b'+' | b'*' | b'{' => {
                if let Some((next_i, is_unbounded)) = parse_quantifier(i) {
                    if is_unbounded {
                        if let Some(top) = group_stack.last_mut() {
                            top.1 = true;
                        }
                    }
                    i = next_i;
                    continue;
                }
                i += 1;
            }
            _ => {
                i += 1;
            }
        }
    }
    false
}

/// Checks if a repeated group body like `a|aa` or `\w|\w` has top-level alternation branches
/// where one branch is an exact prefix of another (causing exponential backtracking under `+`/`*`).
fn has_overlapping_alternation(body: &str) -> bool {
    if !body.contains('|') {
        return false;
    }
    let mut branches: Vec<&str> = Vec::new();
    let bytes = body.as_bytes();
    let mut depth = 0i32;
    let mut in_class = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        let b = bytes[i];
        if b == b'\\' {
            i += 2;
            continue;
        }
        if in_class {
            if b == b']' {
                in_class = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'[' => in_class = true,
            b'(' => depth += 1,
            b')' => depth -= 1,
            b'|' if depth == 0 => {
                branches.push(&body[start..i]);
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    branches.push(&body[start..]);
    if branches.len() < 2 {
        return false;
    }
    for (idx, &a) in branches.iter().enumerate() {
        if a.is_empty() {
            continue;
        }
        for &b in branches.iter().skip(idx + 1) {
            if b.is_empty() {
                continue;
            }
            if a == b || a.starts_with(b) || b.starts_with(a) {
                return true;
            }
        }
    }
    false
}

/// The pattern in a template such as `^${name}(\\d+)+$`. Each inserted value counts as one
/// character that nothing else in the pattern reads.
fn template_pattern(arg: &str) -> Option<String> {
    let raw = arg.strip_prefix("String.raw");
    let body = raw.unwrap_or(arg).strip_prefix('`')?.strip_suffix('`')?;
    let mut pattern = String::new();
    let mut chars = body.chars().peekable();
    let mut values = 0u8;
    while let Some(c) = chars.next() {
        if c == '$' && chars.peek() == Some(&'{') {
            let mut depth = 0usize;
            for inner in chars.by_ref() {
                match inner {
                    '{' => depth += 1,
                    '}' => depth -= 1,
                    _ => {}
                }
                if depth == 0 {
                    break;
                }
            }
            values = values % 8 + 1;
            pattern.push(char::from(values));
        } else if c == '\\' && raw.is_none() {
            pattern.push(match chars.next()? {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                other => other,
            });
        } else {
            pattern.push(c);
        }
    }
    Some(pattern)
}

/// CWE-1333: Dynamic `new RegExp(tainted)` / `RegExp(tainted)` or static catastrophic-backtracking
/// nested-quantifier regex patterns passed to `RegExp("^([a-z]+)+$")`.
pub(super) fn redos_sink(
    c: &Callee,
    m: &str,
    args: &[AbstractValue],
    raw: &str,
) -> Option<FrameworkSinkHit> {
    if m != "RegExp"
        || !(c.bare() || (c.n() == 2 && c.root_in(&["window", "globalThis", "global"])))
    {
        return None;
    }
    let fixed = const_str(args.first());
    let built = || template_pattern(&arg_text(raw, 0)?);
    // The text of a template still has its `\\s`, which no pattern test may read as it stands.
    let slow = match fixed.filter(|_| built().is_none()) {
        Some(pat) => has_nested_quantifier_redos(pat),
        None => built().is_some_and(|pat| {
            crate::verifier::regex_ambiguity::loops_are_ambiguous(&pat) == Some(true)
        }),
    };
    if slow {
        return hit(
            "CWE-1333",
            MASK_NONE,
            "otto.verifier.js.redos",
            "Regular expression contains nested quantifiers vulnerable to ReDoS.",
            SinkArgScope::Unconditional,
        );
    }
    if fixed.is_some() {
        return None;
    }
    hit(
        "CWE-1333",
        MASK_NONE,
        "otto.verifier.js.redos",
        "Tainted input passed to RegExp constructor risks Regular Expression Denial of Service (ReDoS).",
        SinkArgScope::Index(0),
    )
}

/// CWE-347: JWT flaws (`algorithms: ['none']` / `alg: 'none'`, hardcoded string literal secret in
/// `jwt.sign` / `jwt.verify`). Unverified `jwt.decode` without `jwt.verify` is handled in
/// `polyglot.rs` with enclosing-function context.
pub(super) fn jwt_sink(
    c: &Callee,
    m: &str,
    args: &[AbstractValue],
    raw: &str,
) -> Option<FrameworkSinkHit> {
    let jwt_recv = c.root_in(&["jwt", "jsonwebtoken", "jose"]) || c.recv_lower().contains("jwt");
    if !jwt_recv {
        return None;
    }
    let sq = squash_ws(raw).to_ascii_lowercase();
    if matches!(m, "verify" | "sign" | "jwtVerify") {
        let alg_none = sq.contains("algorithms:['none'")
            || sq.contains("algorithms:[\"none\"")
            || sq.contains("'none']")
            || sq.contains("\"none\"]")
            || sq.contains(",'none'")
            || sq.contains(",\"none\"")
            || sq.contains("algorithm:'none'")
            || sq.contains("algorithm:\"none\"")
            || sq.contains("alg:'none'")
            || sq.contains("alg:\"none\"");
        if alg_none {
            return hit(
                "CWE-347",
                MASK_NONE,
                "otto.verifier.js.jwt-alg-none",
                "JWT verification/signing permits the insecure 'none' algorithm.",
                SinkArgScope::Unconditional,
            );
        }
        if matches!(m, "sign" | "verify") {
            if let Some(secret) = const_str(args.get(1)) {
                if secret.len() >= 4 && !crate::secrets_scanner::is_placeholder_value(secret) {
                    return hit(
                        "CWE-347",
                        MASK_NONE,
                        "otto.verifier.js.jwt-hardcoded-secret",
                        "Hardcoded string literal secret passed to jwt.sign/jwt.verify.",
                        SinkArgScope::Unconditional,
                    );
                }
            }
        }
    }
    None
}

/// CWE-502 (`node-serialize`, `js-yaml` unsafe schema), CWE-643 (`xpath`), CWE-611 (`libxmljs`
/// with `noent: true`), CWE-90 (`ldapjs` search filter/base injection).
pub(super) fn misc_sink(c: &Callee, m: &str, raw: &str) -> Option<FrameworkSinkHit> {
    let recv_l = c.recv_lower();
    match m {
        "unserialize" if c.bare() || c.root_in(&["serialize", "nodeSerialize", "serializer"]) => {
            hit(
                "CWE-502",
                CWE_MASK_DESER,
                "otto.verifier.js.unsafe-deserialization",
                "Tainted data reaches node-serialize unserialize (IIFE execution).",
                SinkArgScope::Index(0),
            )
        }
        // `js-yaml`: v4 `yaml.load` uses `DEFAULT_SCHEMA` (safe); ONLY explicit unsafe schemas
        // (`DEFAULT_FULL_SCHEMA` / `FULL_SCHEMA`) allow JS function/RegExp deserialization.
        "load" | "loadAll" | "safeLoad" | "safeLoadAll"
            if (c.root_in(&["yaml", "jsYaml", "YAML"]) || recv_l.contains("yaml")) && {
                let sq = squash_ws(raw);
                let types = "require('js-yaml-js-types').";
                sq.contains("FULL_SCHEMA")
                    || sq.contains(&format!("{types}all"))
                    || sq.contains(&format!("{types}function"))
            } =>
        {
            hit(
                "CWE-502",
                CWE_MASK_DESER,
                "otto.verifier.js.unsafe-deserialization",
                "Tainted YAML deserialized with unsafe js-yaml FULL_SCHEMA.",
                SinkArgScope::Index(0),
            )
        }
        "select" | "select1" | "evaluate" | "parse"
            if c.root() == "xpath" || (m == "evaluate" && c.root() == "document") =>
        {
            hit(
                "CWE-643",
                CWE_MASK_XPATHI,
                "otto.verifier.js.xpath-injection",
                "Tainted XPath expression evaluated.",
                SinkArgScope::Index(0),
            )
        }
        "parseXml" | "parseXmlString" | "parseXmlAsync"
            if squash_ws(raw).contains("noent:true") =>
        {
            hit(
                "CWE-611",
                CWE_MASK_XXE,
                "otto.verifier.js.xxe",
                "Tainted XML parsed with external entity expansion (noent: true).",
                SinkArgScope::Index(0),
            )
        }
        // `ldapjs`: `client.search(base, { filter }, cb)` checks base DN and options (FirstN(2)).
        "search" if recv_l.contains("ldap") => hit(
            "CWE-90",
            CWE_MASK_LDAPI,
            "otto.verifier.js.ldap-injection",
            "Tainted LDAP search base or filter reaches ldapjs client.search.",
            SinkArgScope::FirstN(2),
        ),
        _ => None,
    }
}
