//! Server-side pre-request / post-response script runtime for API-client
//! automations. Runs the user's JS through `boa_engine` with a `pm` object
//! whose surface is ported verbatim from the interactive runner
//! (`ui/src/lib/api/scripts.ts`), so a script behaves the same whether the
//! user clicks Send or an automation replays the stored request. Like the UI
//! runtime this is a convenience engine, not a security sandbox.
//!
//! boa's loop limit is PER LOOP (nested loops multiply it) and it has no
//! wall-clock or heap bound, so a script from an imported collection could pin
//! a thread forever or abort the process on allocation failure. The daemon
//! therefore runs every script through [`run_pre_request_isolated`] /
//! [`run_post_response_isolated`]: in a child `ottod apiclient-script`
//! process (registered with [`set_script_host`]) that is killed after
//! [`SCRIPT_TIMEOUT`], so a runaway or OOM script costs one child, never the
//! daemon. At most [`MAX_CONCURRENT_SCRIPTS`] run at once. Without a
//! registered host a script is refused, except in this crate's unit tests or
//! a process that called [`allow_in_process_scripts`] (other crates' tests,
//! tools): those run it in-process on the blocking pool, unbounded.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::Duration;

use base64::engine::general_purpose::{STANDARD, URL_SAFE_NO_PAD};
use base64::Engine as _;
use boa_engine::{js_string, Context, JsResult, JsString, JsValue, NativeFunction, Source};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Semaphore;

/// Mutable request view a pre-request script works on. `headers` keeps the
/// wire `[{key,value,enabled}]` shape so mutations round-trip losslessly.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptRequest {
    pub method: String,
    pub url: String,
    pub headers: Value,
    pub body: String,
}

/// Response view handed to a post-response script.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptResponse {
    pub code: u16,
    pub status: String,
    pub response_time: i64,
    /// Lower-cased header name → value (mirrors the UI runner).
    pub headers: BTreeMap<String, String>,
    pub body_text: String,
}

/// One `pm.test(...)` result.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScriptTest {
    pub name: String,
    pub passed: bool,
    #[serde(default)]
    pub error: Option<String>,
}

/// Outcome of one script run. `error` is a script-level failure (syntax or
/// uncaught throw); individual test failures land in `tests` instead.
#[derive(Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptOutcome {
    pub logs: Vec<String>,
    pub error: Option<String>,
    /// The line of the script's own text `error` is about, when known.
    pub error_line: Option<u32>,
    pub tests: Vec<ScriptTest>,
    pub vars: BTreeMap<String, String>,
    pub request: Option<ScriptRequest>,
}

#[derive(Deserialize)]
struct RawOutcome {
    #[serde(default)]
    logs: Vec<String>,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    tests: Vec<ScriptTest>,
    #[serde(default)]
    vars: BTreeMap<String, String>,
    #[serde(default)]
    req: Option<ScriptRequest>,
}

/// The `pm` definition, ported from `ui/src/lib/api/scripts.ts`. Expects
/// `__ctx` (vars + req/resp) to be defined; leaves `pm`, `__logs`, `__tests`,
/// `console` in scope.
const PRELUDE: &str = r#"
const __logs = [];
const __tests = [];
const __vars = __ctx.vars;
const __str = (x) => (typeof x === 'string' ? x : JSON.stringify(x));
const console = {
  log: (...a) => __logs.push(a.map(__str).join(' ')),
  error: (...a) => __logs.push('ERROR: ' + a.map(String).join(' ')),
  warn: (...a) => __logs.push('WARN: ' + a.map(String).join(' ')),
  info: (...a) => __logs.push(a.map(String).join(' ')),
};
const __v = {
  get: (k) => __vars[k],
  set: (k, v) => { __vars[k] = typeof v === 'string' ? v : JSON.stringify(v); },
  unset: (k) => { delete __vars[k]; },
  has: (k) => k in __vars,
  toObject: () => Object.assign({}, __vars),
};
function __expect(actual) {
  const make = (negated) => {
    const assert = (cond, msg) => {
      const ok = negated ? !cond : !!cond;
      if (!ok) throw new Error(negated ? 'not: ' + msg : msg);
    };
    const deepEq = (e) => assert(JSON.stringify(actual) === JSON.stringify(e),
      'expected ' + JSON.stringify(actual) + ' to equal ' + JSON.stringify(e));
    const strictEq = (e) => assert(actual === e,
      'expected ' + JSON.stringify(actual) + ' to equal ' + JSON.stringify(e));
    const includes = (e) => assert(
      (typeof actual === 'string' && actual.includes(String(e)))
        || (Array.isArray(actual) && actual.includes(e))
        || (actual && typeof actual === 'object' && Object.prototype.hasOwnProperty.call(actual, e)),
      'expected ' + JSON.stringify(actual) + ' to include ' + JSON.stringify(e));
    const typeCheck = (t) => {
      const want = String(t).toLowerCase();
      const got = actual === null ? 'null' : Array.isArray(actual) ? 'array' : typeof actual;
      assert(got === want, 'expected ' + JSON.stringify(actual) + ' to be a ' + want);
    };
    const obj = {
      toBe: strictEq,
      toEqual: deepEq,
      equal: strictEq,
      equals: strictEq,
      eq: strictEq,
      eql: deepEq,
      toContain: includes,
      include: includes,
      includes: includes,
      contain: includes,
      contains: includes,
      toBeTruthy: () => assert(!!actual, 'expected ' + JSON.stringify(actual) + ' to be truthy'),
      toBeFalsy: () => assert(!actual, 'expected ' + JSON.stringify(actual) + ' to be falsy'),
      above: (n) => assert(Number(actual) > n, 'expected ' + actual + ' to be above ' + n),
      below: (n) => assert(Number(actual) < n, 'expected ' + actual + ' to be below ' + n),
      least: (n) => assert(Number(actual) >= n, 'expected ' + actual + ' to be at least ' + n),
      most: (n) => assert(Number(actual) <= n, 'expected ' + actual + ' to be at most ' + n),
      a: typeCheck,
      an: typeCheck,
      status: (code) => {
        const got = actual && typeof actual === 'object' && 'code' in actual ? actual.code : actual;
        assert(got === code, 'expected status ' + got + ' to equal ' + code);
      },
      header: (name, val) => {
        const lower = String(name).toLowerCase();
        const hdrs = actual && typeof actual === 'object' && actual.headers ? actual.headers : {};
        const got = typeof hdrs.get === 'function' ? hdrs.get(lower) : hdrs[lower];
        if (val === undefined) {
          assert(got !== undefined, 'expected header ' + name + ' to exist');
        } else {
          assert(got === val, 'expected header ' + name + ' (' + JSON.stringify(got) + ') to equal ' + JSON.stringify(val));
        }
      },
      property: (prop, val) => {
        const has = actual !== null && actual !== undefined && Object.prototype.hasOwnProperty.call(actual, prop);
        assert(has, 'expected ' + JSON.stringify(actual) + ' to have property ' + JSON.stringify(prop));
        if (val !== undefined && !negated) {
          assert(actual[prop] === val, 'expected property ' + prop + ' (' + JSON.stringify(actual[prop]) + ') to equal ' + JSON.stringify(val));
        }
      },
      lengthOf: (n) => {
        const len = actual && typeof actual.length === 'number' ? actual.length : undefined;
        assert(len === n, 'expected length ' + len + ' to equal ' + n);
      },
      match: (re) => assert(re instanceof RegExp ? re.test(String(actual)) : new RegExp(String(re)).test(String(actual)),
        'expected ' + JSON.stringify(actual) + ' to match ' + String(re)),
    };
    const chain = () => obj;
    for (const k of ['to', 'be', 'been', 'is', 'that', 'which', 'and', 'has', 'have', 'with', 'at', 'of', 'same', 'but', 'does', 'still']) {
      Object.defineProperty(obj, k, { get: chain, enumerable: false });
    }
    Object.defineProperty(obj, 'not', { get: () => make(!negated), enumerable: false });
    Object.defineProperty(obj, 'deep', {
      get: () => Object.assign(Object.create(obj), { equal: deepEq, equals: deepEq, eq: deepEq }),
      enumerable: false,
    });
    Object.defineProperty(obj, 'ok', {
      get: () => { assert(!!actual, 'expected ' + JSON.stringify(actual) + ' to be truthy'); return obj; },
      enumerable: false,
    });
    Object.defineProperty(obj, 'true', {
      get: () => { assert(actual === true, 'expected ' + JSON.stringify(actual) + ' to be true'); return obj; },
      enumerable: false,
    });
    Object.defineProperty(obj, 'false', {
      get: () => { assert(actual === false, 'expected ' + JSON.stringify(actual) + ' to be false'); return obj; },
      enumerable: false,
    });
    Object.defineProperty(obj, 'null', {
      get: () => { assert(actual === null, 'expected ' + JSON.stringify(actual) + ' to be null'); return obj; },
      enumerable: false,
    });
    Object.defineProperty(obj, 'undefined', {
      get: () => { assert(actual === undefined, 'expected ' + JSON.stringify(actual) + ' to be undefined'); return obj; },
      enumerable: false,
    });
    Object.defineProperty(obj, 'exist', {
      get: () => { assert(actual !== null && actual !== undefined, 'expected value to exist'); return obj; },
      enumerable: false,
    });
    return obj;
  };
  return make(false);
}
"#;

const PRE_PM: &str = r#"
const __req = __ctx.req;
const __headers = {
  add: (h) => __req.headers.push({ key: h.key, value: h.value, enabled: true }),
  upsert: (h) => {
    const i = __req.headers.findIndex((x) => x.key.toLowerCase() === h.key.toLowerCase());
    if (i >= 0) __req.headers[i] = Object.assign({}, __req.headers[i], { value: h.value });
    else __req.headers.push({ key: h.key, value: h.value, enabled: true });
  },
  remove: (k) => { __req.headers = __req.headers.filter((x) => x.key.toLowerCase() !== k.toLowerCase()); },
  get: (k) => { const f = __req.headers.find((x) => x.key.toLowerCase() === k.toLowerCase()); return f ? f.value : undefined; },
};
const pm = {
  environment: __v, variables: __v, globals: __v, expect: __expect,
  request: {
    get method() { return __req.method; }, set method(m) { __req.method = m; },
    get url() { return __req.url; }, set url(u) { __req.url = u; },
    get body() { return __req.body; }, set body(b) { __req.body = b; },
    headers: __headers,
    addHeader: __headers.add,
  },
};
"#;

const POST_PM: &str = r#"
const __resp = __ctx.resp;
const __respHeaders = Object.assign({}, __resp.headers);
Object.defineProperties(__respHeaders, {
  get: {
    value: (k) => __respHeaders[String(k).toLowerCase()],
    enumerable: false,
  },
  has: {
    value: (k) => String(k).toLowerCase() in __respHeaders,
    enumerable: false,
  },
});
let __jsonMemoInit = false;
let __jsonMemoVal;
let __jsonMemoErr;
const __response = {
  code: __resp.code,
  status: __resp.status,
  responseTime: __resp.response_time,
  headers: __respHeaders,
  text: () => __resp.body_text,
  json: () => {
    if (!__jsonMemoInit) {
      __jsonMemoInit = true;
      try { __jsonMemoVal = JSON.parse(__resp.body_text); }
      catch (e) { __jsonMemoErr = e; }
    }
    if (__jsonMemoErr) throw __jsonMemoErr;
    return __jsonMemoVal;
  },
};
Object.defineProperty(__response, 'to', {
  get: () => __expect(__response).to,
  enumerable: false,
});
const pm = {
  environment: __v, variables: __v, globals: __v, expect: __expect,
  response: __response,
  test: (name, fn) => {
    try { fn(); __tests.push({ name: name, passed: true }); }
    catch (e) { __tests.push({ name: name, passed: false, error: e instanceof Error ? e.message : String(e) }); }
  },
};
"#;

/// `pm.jwt` and `pm.crypto`, as `ui/src/lib/api/scriptCrypto.ts` has them (same
/// answers and same errors: `scriptCryptoVectors.json`). The hashing is
/// [`hmac_native`].
const SIGNING: &str = r#"
const __key = (key, fn) => {
  if (typeof key !== 'string' || !key || /^\s*\{\{[^{}]*\}\}\s*$/.test(key)) {
    throw new TypeError(fn + ' has no key to sign with. A script never sees a key from the Keychain: use the login type "Signed token (JWT)" instead.');
  }
  return key;
};
Object.assign(pm, {
  jwt: {
    sign: (claims, key, options) => {
      if (typeof claims !== 'object' || claims === null || Array.isArray(claims)) throw new TypeError('pm.jwt.sign: the claims are an object, for example { sub: "me" }.');
      const text = __key(key, 'pm.jwt.sign');
      const { algorithm = 'HS256', expiresInMinutes: minutes, keyEncoding = 'text' } = options ?? {};
      if (!['HS256', 'HS384', 'HS512'].includes(algorithm)) throw new TypeError('pm.jwt.sign supports HS256, HS384 and HS512. For RS256 and ES256 use the login type "Signed token (JWT)".');
      if (minutes !== undefined && !(typeof minutes === 'number' && Number.isFinite(minutes) && minutes > 0)) throw new TypeError('pm.jwt.sign: expiresInMinutes is a number above 0.');
      if (!['text', 'base64', 'base64-decoded'].includes(keyEncoding)) throw new TypeError("pm.jwt.sign: keyEncoding is 'text', 'base64' or 'base64-decoded'.");
      const body = minutes === undefined ? claims : { ...claims, exp: Math.floor(Date.now() / 1000) + Math.round(minutes * 60) };
      const token = __hmac('jwt', JSON.stringify(body), text, algorithm, keyEncoding);
      if (token === null) throw new TypeError('pm.jwt.sign: the key is not base64.');
      return token;
    },
  },
  crypto: {
    hmacSha256: (text, key, encoding = 'hex') => {
      const secret = __key(key, 'pm.crypto.hmacSha256');
      if (encoding !== 'hex' && encoding !== 'base64') throw new TypeError("pm.crypto.hmacSha256 answers in 'hex' or 'base64'.");
      return __hmac(encoding, String(text), secret, 'HS256', 'text');
    },
  },
});
"#;

/// `__hmac(form, text, key, algorithm, keyEncoding)` of [`SIGNING`]: the signed
/// token over the payload `text` (`form` `jwt`), or its digest as `hex` or
/// `base64`. `null`: the key is not the base64 it should be.
fn hmac_native(_this: &JsValue, args: &[JsValue], context: &mut Context) -> JsResult<JsValue> {
    let mut texts = Vec::with_capacity(5);
    for at in 0..5 {
        let arg = args.get(at).cloned().unwrap_or_default();
        texts.push(arg.to_string(context)?.to_std_string_lossy());
    }
    let [form, text, key, algorithm, encoding] = texts.as_slice() else {
        return Ok(JsValue::null());
    };
    let Some(key) = crate::jwt::hmac_key(key, encoding) else {
        return Ok(JsValue::null());
    };
    let input = match form.as_str() {
        "jwt" => crate::jwt::signing_input(algorithm, text),
        _ => text.clone(),
    };
    let digest = crate::jwt::hmac_sign(algorithm, &key, input.as_bytes()).unwrap_or_default();
    let out = match form.as_str() {
        "jwt" => format!("{input}.{}", URL_SAFE_NO_PAD.encode(digest)),
        "base64" => STANDARD.encode(digest),
        _ => hex::encode(digest),
    };
    Ok(JsString::from(out).into())
}

/// Wrap user code so an uncaught throw is captured, then serialize the whole
/// outcome as the eval result.
fn epilogue(kind: &str) -> String {
    format!(
        r#"
let __err = null;
try {{ __user(pm, console); }}
catch (e) {{ __err = (e && e.name) ? (e.name + ': ' + e.message) : String(e); }}
JSON.stringify({{ logs: __logs, tests: __tests, vars: __vars, error: __err, req: {} }});
"#,
        if kind == "pre" { "__req" } else { "null" }
    )
}

fn run(kind: &str, user_code: &str, ctx_json: &Value) -> ScriptOutcome {
    let pm_def = if kind == "pre" { PRE_PM } else { POST_PM };
    let src = format!(
        "const __ctx = {ctx};\n{prelude}\n{pm}\n{SIGNING}\nconst __user = function(pm, console) {{\n{code}\n}};\n{epi}",
        ctx = ctx_json,
        prelude = PRELUDE,
        pm = pm_def,
        code = user_code,
        epi = epilogue(kind),
    );

    let mut context = Context::default();
    // A hostile/buggy loop errors out instead of pinning the daemon.
    context
        .runtime_limits_mut()
        .set_loop_iteration_limit(1_000_000);
    context.runtime_limits_mut().set_recursion_limit(512);
    let hmac = NativeFunction::from_fn_ptr(hmac_native);
    if let Err(e) = context.register_global_callable(js_string!("__hmac"), 5, hmac) {
        return ScriptOutcome {
            error: Some(format!("{e}")),
            ..Default::default()
        };
    }

    match context.eval(Source::from_bytes(src.as_bytes())) {
        Ok(v) => {
            let raw = v
                .to_string(&mut context)
                .map(|s| s.to_std_string_escaped())
                .unwrap_or_default();
            match serde_json::from_str::<RawOutcome>(&raw) {
                Ok(o) => ScriptOutcome {
                    logs: o.logs,
                    error: o.error,
                    error_line: None,
                    tests: o.tests,
                    vars: o.vars,
                    request: o.req,
                },
                Err(e) => ScriptOutcome {
                    error: Some(format!("script outcome parse failed: {e}")),
                    ..Default::default()
                },
            }
        }
        // Syntax error in the user code (it is parsed as part of the whole
        // source) or an engine-level failure (e.g. loop limit).
        Err(e) => ScriptOutcome {
            error: Some(format!("{e}")),
            ..Default::default()
        },
    }
}

/// Run a pre-request script: may mutate the request and set variables.
pub fn run_pre_request(
    code: &str,
    request: &ScriptRequest,
    vars: &BTreeMap<String, String>,
) -> ScriptOutcome {
    if code.trim().is_empty() {
        return ScriptOutcome {
            vars: vars.clone(),
            request: Some(request.clone()),
            ..Default::default()
        };
    }
    let ctx = serde_json::json!({ "vars": vars, "req": request });
    run("pre", code, &ctx)
}

/// Run a post-response (tests) script: reads the response, may set variables.
pub fn run_post_response(
    code: &str,
    response: &ScriptResponse,
    vars: &BTreeMap<String, String>,
) -> ScriptOutcome {
    if code.trim().is_empty() {
        return ScriptOutcome {
            vars: vars.clone(),
            ..Default::default()
        };
    }
    let ctx = serde_json::json!({ "vars": vars, "resp": response });
    run("post", code, &ctx)
}

/// `argv[1]` that makes `ottod` run ONE script from stdin (`child_main`).
pub const CHILD_ARG: &str = "apiclient-script";
/// Wall clock a script may run before its child process is killed.
pub const SCRIPT_TIMEOUT: Duration = Duration::from_secs(10);
/// Scripts running at once, daemon-wide (each may burn a core until killed).
pub const MAX_CONCURRENT_SCRIPTS: usize = 4;
/// Cap on a child's stdout (the serialized outcome).
const CHILD_OUTPUT_CAP: u64 = 32 * 1024 * 1024;
/// Memory one script child may use (S6-307). Four `s += s` children growing
/// for the whole [`SCRIPT_TIMEOUT`] would otherwise push the host into
/// compression/swap under the daemon and every agent PTY. Enforced twice:
/// `RLIMIT_DATA` at exec (the kernel bound on Linux; macOS ignores it for
/// `mmap`), and the child's own peak-RSS watchdog ([`spawn_memory_watchdog`]),
/// which is what holds on macOS.
pub const CHILD_MEMORY_CAP: u64 = 512 * 1024 * 1024;
/// CPU seconds a child may burn (`RLIMIT_CPU`) — a backstop to the wall-clock
/// kill should the parent's timer not fire.
const CHILD_CPU_SECS: u64 = SCRIPT_TIMEOUT.as_secs() + 5;
/// Exit status of a child the memory watchdog stopped.
pub const CHILD_EXIT_OOM: i32 = 86;

static SCRIPT_HOST: OnceLock<PathBuf> = OnceLock::new();
pub(crate) static SCRIPT_SLOTS: Semaphore = Semaphore::const_new(MAX_CONCURRENT_SCRIPTS);

/// Register the executable that runs scripts out of process (`ottod` itself,
/// dispatching [`CHILD_ARG`] to [`child_main`]). First call wins.
pub fn set_script_host(exe: PathBuf) {
    let _ = SCRIPT_HOST.set(exe);
}

/// One script job, as sent to the child on stdin.
#[derive(Serialize, Deserialize)]
struct ChildJob {
    kind: String,
    code: String,
    ctx: Value,
}

/// Entry point of `ottod apiclient-script`: read one [`ChildJob`] from stdin,
/// run it, write the [`ScriptOutcome`] JSON to stdout. Returns success.
pub fn child_main() -> bool {
    use std::io::{Read, Write};
    spawn_memory_watchdog(CHILD_MEMORY_CAP);
    let mut input = Vec::new();
    if std::io::stdin().read_to_end(&mut input).is_err() {
        return false;
    }
    let Ok(job) = serde_json::from_slice::<ChildJob>(&input) else {
        return false;
    };
    let outcome = run(&job.kind, &job.code, &job.ctx);
    let Ok(out) = serde_json::to_vec(&outcome) else {
        return false;
    };
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(&out).is_ok() && stdout.flush().is_ok()
}

/// Peak resident set size of this process, in bytes (`ru_maxrss` is bytes on
/// macOS, KiB on Linux).
fn peak_rss_bytes() -> u64 {
    // SAFETY: getrusage only writes the zeroed struct we hand it.
    let mut usage: libc::rusage = unsafe { std::mem::zeroed() };
    if unsafe { libc::getrusage(libc::RUSAGE_SELF, &mut usage) } != 0 {
        return 0;
    }
    let max = u64::try_from(usage.ru_maxrss).unwrap_or(0);
    if cfg!(target_os = "macos") {
        max
    } else {
        max.saturating_mul(1024)
    }
}

/// In a helper child only: a thread that exits the process with
/// [`CHILD_EXIT_OOM`] once its peak RSS passes `cap` (polled every 20 ms).
/// boa has no heap bound and macOS does not enforce `RLIMIT_DATA` on `mmap`,
/// so this is the bound that holds there; the parent reports the exit as a
/// memory failure.
pub fn spawn_memory_watchdog(cap: u64) {
    let _ = std::thread::Builder::new()
        .name("mem-watchdog".into())
        .spawn(move || loop {
            if peak_rss_bytes() > cap {
                std::process::exit(CHILD_EXIT_OOM);
            }
            std::thread::sleep(Duration::from_millis(20));
        });
}

/// `pre_exec` hook for a script child: best-effort `RLIMIT_DATA` and
/// `RLIMIT_CPU`. A refused `setrlimit` never blocks the spawn (the watchdog
/// and the wall-clock kill still apply).
#[cfg(unix)]
fn limit_child_resources() -> std::io::Result<()> {
    fn set(resource: libc::c_int, value: u64) {
        let lim = libc::rlimit {
            rlim_cur: value as libc::rlim_t,
            rlim_max: value as libc::rlim_t,
        };
        // SAFETY: async-signal-safe syscall on a stack value, between fork
        // and exec.
        unsafe {
            libc::setrlimit(resource as _, &lim);
        }
    }
    set(libc::RLIMIT_DATA as libc::c_int, CHILD_MEMORY_CAP);
    set(libc::RLIMIT_CPU as libc::c_int, CHILD_CPU_SECS);
    Ok(())
}

fn failed(error: String) -> ScriptOutcome {
    ScriptOutcome {
        error: Some(error),
        ..Default::default()
    }
}

/// Run `job` in `program args…`, killing it after `timeout`. Any failure
/// (spawn, crash, OOM abort, timeout, garbage output) is a script error.
async fn run_in_child(
    program: &OsStr,
    args: &[&str],
    job: &ChildJob,
    timeout: Duration,
) -> ScriptOutcome {
    let payload = match serde_json::to_vec(job) {
        Ok(p) => p,
        Err(e) => return failed(format!("script encode failed: {e}")),
    };
    let mut cmd = tokio::process::Command::new(program);
    cmd.args(args)
        // The script is pure JS over stdin/stdout: it needs nothing from the
        // daemon's environment (tokens, proxy settings, keychain paths…).
        .env_clear()
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true);
    // SAFETY: the hook only calls setrlimit (async-signal-safe).
    #[cfg(unix)]
    unsafe {
        cmd.pre_exec(limit_child_resources);
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return failed(format!("script runner failed to start: {e}")),
    };
    let (Some(mut stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        return failed("script runner has no stdio".into());
    };
    let exchange = async {
        // A child that dies early closes stdin; its exit status says why.
        let _ = stdin.write_all(&payload).await;
        drop(stdin);
        let mut out = Vec::new();
        stdout.take(CHILD_OUTPUT_CAP).read_to_end(&mut out).await?;
        let status = child.wait().await?;
        Ok::<_, std::io::Error>((status, out))
    };
    let result = tokio::time::timeout(timeout, exchange).await;
    match result {
        Ok(Ok((status, out))) if status.success() => serde_json::from_slice(&out)
            .unwrap_or_else(|e| failed(format!("script outcome parse failed: {e}"))),
        Ok(Ok((status, _))) if status.code() == Some(CHILD_EXIT_OOM) => failed(format!(
            "script stopped: it used more than {} MiB of memory",
            CHILD_MEMORY_CAP / (1024 * 1024)
        )),
        Ok(Ok((status, _))) => failed(format!(
            "script runner failed ({status}) — the script may have exhausted memory"
        )),
        Ok(Err(e)) => failed(format!("script runner I/O failed: {e}")),
        Err(_) => {
            let _ = child.start_kill();
            failed(format!(
                "script timed out after {} s and was stopped",
                timeout.as_secs()
            ))
        }
    }
}

async fn run_isolated(kind: &str, code: &str, ctx: Value) -> ScriptOutcome {
    let Ok(_slot) = SCRIPT_SLOTS.acquire().await else {
        return failed("script runner unavailable".into());
    };
    let job = ChildJob {
        kind: kind.to_string(),
        code: code.to_string(),
        ctx,
    };
    match SCRIPT_HOST.get() {
        Some(exe) => run_in_child(exe.as_os_str(), &[CHILD_ARG], &job, SCRIPT_TIMEOUT).await,
        None => run_without_host(job, in_process_allowed()).await,
    }
}

/// No registered host: in-process has no wall-clock, CPU or memory bound, so
/// only test builds (and a process that opted in) run scripts that way. The
/// release daemon registers its host at startup; if that failed, it refuses.
async fn run_without_host(job: ChildJob, allowed: bool) -> ScriptOutcome {
    if !allowed {
        return failed(
            "scripts can't run: the isolated script runner is not available (restart Otto)".into(),
        );
    }
    tokio::task::spawn_blocking(move || run(&job.kind, &job.code, &job.ctx))
        .await
        .unwrap_or_else(|e| failed(format!("script task failed: {e}")))
}

static IN_PROCESS_SCRIPTS: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Let this process run scripts in-process, without the child runner's
/// time and memory limits — for tests and tools, never the daemon.
pub fn allow_in_process_scripts() {
    IN_PROCESS_SCRIPTS.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// Test and debug builds (other crates' tests link this crate without
/// `cfg(test)`) or an explicit [`allow_in_process_scripts`]; never a release
/// daemon.
fn in_process_allowed() -> bool {
    cfg!(any(test, debug_assertions))
        || IN_PROCESS_SCRIPTS.load(std::sync::atomic::Ordering::Relaxed)
}

/// [`run_pre_request`], isolated (out of process when a host is registered,
/// bounded by [`SCRIPT_TIMEOUT`]) — what the daemon calls.
pub async fn run_pre_request_isolated(
    code: &str,
    request: &ScriptRequest,
    vars: &BTreeMap<String, String>,
) -> ScriptOutcome {
    if code.trim().is_empty() {
        return run_pre_request(code, request, vars);
    }
    let ctx = serde_json::json!({ "vars": vars, "req": request });
    run_isolated("pre", code, ctx).await
}

/// [`run_post_response`], isolated like [`run_pre_request_isolated`].
pub async fn run_post_response_isolated(
    code: &str,
    response: &ScriptResponse,
    vars: &BTreeMap<String, String>,
) -> ScriptOutcome {
    if code.trim().is_empty() {
        return run_post_response(code, response, vars);
    }
    let ctx = serde_json::json!({ "vars": vars, "resp": response });
    run_isolated("post", code, ctx).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The page's engine is held to the same examples.
    #[test]
    fn scripts_sign_the_shared_examples() {
        const EXAMPLES: &str = include_str!("../../../ui/src/lib/api/scriptCryptoVectors.json");
        let all: serde_json::Value = serde_json::from_str(EXAMPLES).unwrap();
        let clock = format!("Date.now = () => {} * 1000;", all["now_unix"]);
        // As text, so that the claims keep their order.
        let run = |code: String| {
            let request = ScriptRequest {
                method: "GET".into(),
                url: "https://api.test".into(),
                headers: json!([]),
                body: String::new(),
            };
            let code = format!("{clock} const all = {EXAMPLES}; pm.variables.set('out', {code});");
            let out = run_pre_request(&code, &request, &BTreeMap::new());
            (out.vars.get("out").cloned().unwrap_or_default(), out.error)
        };
        for (at, example) in all["jwt"].as_array().unwrap().iter().enumerate() {
            let e = format!("all.jwt[{at}]");
            let (token, error) = run(format!("pm.jwt.sign({e}.claims, {e}.key, {e}.options)"));
            assert_eq!(
                json!(token),
                example["token"],
                "{} {error:?}",
                example["name"]
            );
        }
        for (at, example) in all["hmac_sha256"].as_array().unwrap().iter().enumerate() {
            let e = format!("all.hmac_sha256[{at}]");
            let (digest, error) = run(format!(
                "pm.crypto.hmacSha256({e}.text, {e}.key, {e}.encoding)"
            ));
            assert_eq!(json!(digest), example["digest"], "{error:?}");
        }
        for (code, text) in [
            ("pm.jwt.sign({}, '')", "has no key to sign with"),
            ("pm.jwt.sign({}, '{{KEY}}')", "has no key to sign with"),
            ("pm.jwt.sign('x', 'k')", "the claims are an object"),
            (
                "pm.jwt.sign({}, 'k', {algorithm: 'RS256'})",
                "supports HS256, HS384 and HS512",
            ),
            (
                "pm.jwt.sign({}, 'k', {expiresInMinutes: 0})",
                "a number above 0",
            ),
            (
                "pm.jwt.sign({}, '!!', {keyEncoding: 'base64-decoded'})",
                "the key is not base64",
            ),
            (
                "pm.jwt.sign({}, 'k', {keyEncoding: 'hex'})",
                "keyEncoding is",
            ),
            ("pm.crypto.hmacSha256('a', 'k', 'raw')", "'hex' or 'base64'"),
        ] {
            let error = run(code.into()).1.unwrap_or_default();
            assert!(error.contains(text), "{code}: {error}");
        }
    }

    fn job() -> ChildJob {
        ChildJob {
            kind: "pre".into(),
            code: "for (;;) { for (;;) {} }".into(),
            ctx: json!({}),
        }
    }

    /// S6-04: a child that never finishes is killed at the timeout and the
    /// caller gets a script error — the daemon is never pinned.
    #[tokio::test]
    async fn hung_script_child_is_killed_at_the_timeout() {
        let started = std::time::Instant::now();
        let out = run_in_child(
            OsStr::new("/bin/sleep"),
            &["30"],
            &job(),
            Duration::from_millis(300),
        )
        .await;
        assert!(started.elapsed() < Duration::from_secs(5));
        assert!(out.error.unwrap().contains("timed out"));
    }

    /// S6-04: a child that dies (e.g. aborts on allocation failure) is a
    /// script error, not a daemon crash.
    #[tokio::test]
    async fn crashed_script_child_is_a_script_error() {
        let out = run_in_child(
            OsStr::new("/usr/bin/false"),
            &[],
            &job(),
            Duration::from_secs(5),
        )
        .await;
        assert!(out.error.unwrap().contains("script runner failed"));
    }

    /// S6-307: the child runs with a cleared environment (nothing of the
    /// daemon's — here the test process's `CARGO_MANIFEST_DIR`)
    /// and with `RLIMIT_CPU` / `RLIMIT_DATA` set. A `/bin/sh` stand-in
    /// records what it got and answers an empty outcome.
    #[cfg(unix)]
    #[tokio::test]
    async fn script_child_gets_no_env_and_a_cpu_and_data_limit() {
        let dir = tempfile::tempdir().unwrap();
        let probe = dir.path().join("probe");
        let script = format!(
            "/usr/bin/env > {p}.env; ulimit -t > {p}.cpu; ulimit -d > {p}.data; /bin/cat >/dev/null; echo '{{}}'",
            p = probe.display()
        );
        let out = run_in_child(
            OsStr::new("/bin/sh"),
            &["-c", &script],
            &job(),
            Duration::from_secs(5),
        )
        .await;
        assert!(out.error.is_none(), "{:?}", out.error);
        let env = std::fs::read_to_string(probe.with_extension("env")).unwrap();
        assert!(!env.contains("CARGO_MANIFEST_DIR="), "{env}");
        let cpu = std::fs::read_to_string(probe.with_extension("cpu")).unwrap();
        assert_eq!(cpu.trim(), CHILD_CPU_SECS.to_string());
        let data = std::fs::read_to_string(probe.with_extension("data")).unwrap();
        // `ulimit -d` reports KiB. macOS ignores RLIMIT_DATA (it reads back
        // "unlimited") — there the peak-RSS watchdog is the bound.
        if cfg!(target_os = "macos") {
            assert!(
                ["unlimited", &(CHILD_MEMORY_CAP / 1024).to_string()[..]].contains(&data.trim()),
                "{data}"
            );
        } else {
            assert_eq!(data.trim(), (CHILD_MEMORY_CAP / 1024).to_string());
        }
    }

    /// S6-307: a child stopped by its memory watchdog is reported as a
    /// memory failure (exit status [`CHILD_EXIT_OOM`]).
    #[cfg(unix)]
    #[tokio::test]
    async fn memory_watchdog_exit_is_reported_as_a_memory_failure() {
        let out = run_in_child(
            OsStr::new("/bin/sh"),
            &["-c", &format!("/bin/cat >/dev/null; exit {CHILD_EXIT_OOM}")],
            &job(),
            Duration::from_secs(5),
        )
        .await;
        let err = out.error.unwrap();
        assert!(err.contains("more than 512 MiB"), "{err}");
    }

    #[test]
    fn peak_rss_is_measured() {
        let rss = peak_rss_bytes();
        // A running test binary is well above 1 MiB and below the cap.
        assert!(rss > 1024 * 1024 && rss < 8 * CHILD_MEMORY_CAP, "{rss}");
    }

    /// The child protocol round-trips: what `child_main` writes is what the
    /// parent parses.
    #[test]
    fn outcome_round_trips_over_the_child_protocol() {
        let out = run_pre_request("pm.environment.set('a', 'b');", &req(), &BTreeMap::new());
        let wire = serde_json::to_vec(&out).unwrap();
        let back: ScriptOutcome = serde_json::from_slice(&wire).unwrap();
        assert_eq!(back.vars.get("a").unwrap(), "b");
        assert_eq!(back.request.unwrap().url, req().url);
    }

    /// Without a registered host the isolated runner still works (blocking
    /// pool), so tests and non-daemon binaries keep running scripts.
    #[tokio::test]
    async fn isolated_runner_falls_back_in_process() {
        let out =
            run_pre_request_isolated("pm.environment.set('k', 'v');", &req(), &BTreeMap::new())
                .await;
        assert!(out.error.is_none(), "{:?}", out.error);
        assert_eq!(out.vars.get("k").unwrap(), "v");
    }

    /// Without a registered host and without the test/opt-in allowance, a
    /// script is refused — never run in-process without limits.
    #[tokio::test]
    async fn without_a_host_a_release_daemon_refuses_scripts() {
        let out = run_without_host(job(), false).await;
        let err = out.error.unwrap();
        assert!(err.contains("isolated script runner"), "{err}");
        let ok = run_without_host(
            ChildJob {
                kind: "pre".into(),
                code: "pm.environment.set('k', 'v');".into(),
                ctx: json!({"vars": {}, "req": req()}),
            },
            true,
        )
        .await;
        assert!(ok.error.is_none(), "{:?}", ok.error);
    }

    fn req() -> ScriptRequest {
        ScriptRequest {
            method: "GET".into(),
            url: "https://api.test/users".into(),
            headers: json!([{ "key": "Accept", "value": "application/json", "enabled": true }]),
            body: String::new(),
        }
    }

    #[test]
    fn pre_mutates_request_and_vars() {
        let out = run_pre_request(
            "pm.environment.set('who', 'otto');\n\
             pm.request.headers.upsert({ key: 'X-Trace', value: 'on' });\n\
             pm.request.url = pm.request.url + '?page=2';\n\
             console.log('ready', pm.environment.get('who'));",
            &req(),
            &BTreeMap::new(),
        );
        assert!(out.error.is_none(), "{:?}", out.error);
        assert_eq!(out.vars.get("who").unwrap(), "otto");
        let r = out.request.unwrap();
        assert!(r.url.ends_with("?page=2"));
        let hdrs = r.headers.as_array().unwrap();
        assert!(hdrs
            .iter()
            .any(|h| h["key"] == "X-Trace" && h["value"] == "on"));
        assert_eq!(out.logs, vec!["ready otto"]);
    }

    #[test]
    fn post_tests_and_extraction() {
        let resp = ScriptResponse {
            code: 200,
            status: "OK".into(),
            response_time: 12,
            headers: BTreeMap::from([("content-type".to_string(), "application/json".to_string())]),
            body_text: r#"{"token":"abc","n":3}"#.into(),
        };
        let out = run_post_response(
            "const b = pm.response.json();\n\
             pm.environment.set('auth', b.token);\n\
             pm.test('status ok', () => pm.expect(pm.response.code).toBe(200));\n\
             pm.test('n large', () => pm.expect(b.n).above(10));",
            &resp,
            &BTreeMap::new(),
        );
        assert!(out.error.is_none(), "{:?}", out.error);
        assert_eq!(out.vars.get("auth").unwrap(), "abc");
        assert_eq!(out.tests.len(), 2);
        assert!(out.tests[0].passed);
        assert!(!out.tests[1].passed);
    }

    #[test]
    fn syntax_error_is_captured_not_panicking() {
        let out = run_pre_request("this is not js {", &req(), &BTreeMap::new());
        assert!(out.error.is_some());
    }

    #[test]
    fn runaway_loop_hits_limit() {
        let out = run_pre_request("while (true) {}", &req(), &BTreeMap::new());
        assert!(out.error.is_some());
    }

    #[test]
    fn empty_script_passes_through() {
        let vars = BTreeMap::from([("a".to_string(), "1".to_string())]);
        let out = run_pre_request("   ", &req(), &vars);
        assert!(out.error.is_none());
        assert_eq!(out.vars.get("a").unwrap(), "1");
    }
}
