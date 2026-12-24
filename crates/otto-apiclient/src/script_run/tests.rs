//! Real scripts with the real tools of this computer; a language whose tool is
//! missing is skipped and says so.
#![allow(clippy::disallowed_methods)] // fixtures: blocking is fine here

use std::io::Write as _;
use std::sync::atomic::Ordering;

use otto_core::auth::BoxFuture;
use serde_json::{json, Value};

use super::*;
use crate::scripts::{ScriptRequest, ScriptResponse};

/// The tools on the `PATH` of the tests.
struct OnPath;

impl ToolSource for OnPath {
    fn find_tool<'a>(&'a self, name: &'a str) -> BoxFuture<'a, Option<PathBuf>> {
        Box::pin(async move {
            let path = std::env::var_os("PATH")?;
            std::env::split_paths(&path)
                .map(|dir| dir.join(name))
                .find(|at| at.is_file())
        })
    }
}

struct NoTools;

impl ToolSource for NoTools {
    fn find_tool<'a>(&'a self, _name: &'a str) -> BoxFuture<'a, Option<PathBuf>> {
        Box::pin(async { None })
    }
}

/// The digests of the hosts below. They share one folder, so none of them
/// forgets what another one keeps.
#[derive(Default)]
struct Kept(Mutex<HashMap<String, String>>);

#[async_trait::async_trait]
impl Digests for Kept {
    async fn get(&self, entry: &str) -> otto_core::Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(entry).cloned())
    }
    async fn put(&self, entry: &str, digest: &str) -> otto_core::Result<()> {
        self.0.lock().unwrap().insert(entry.into(), digest.into());
        Ok(())
    }
    async fn retain(&self, _: &[String]) -> otto_core::Result<()> {
        Ok(())
    }
}

fn new_host(data_dir: &Path) -> ScriptHost {
    static KEPT: OnceLock<Arc<Kept>> = OnceLock::new();
    let kept = KEPT.get_or_init(Arc::default).clone();
    ScriptHost::new(data_dir, Arc::new(OnPath), kept)
}

/// One host for all tests: Go and the others compile their library once.
fn shared() -> &'static ScriptHost {
    static SHARED: OnceLock<(tempfile::TempDir, ScriptHost)> = OnceLock::new();
    let (_, host) = SHARED.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let mut host = new_host(dir.path());
        host.now = || 1_766_509_200;
        (dir, host)
    });
    host
}

const LANGS: [ScriptLang; 5] = [
    ScriptLang::Python,
    ScriptLang::Shell,
    ScriptLang::Go,
    ScriptLang::Java,
    ScriptLang::Rust,
];

async fn installed(lang: ScriptLang) -> bool {
    if !otto_sandbox::is_supported() {
        eprintln!("skipped: no sandbox on this system");
        return false;
    }
    match shared().tool(lang).await {
        Ok(tool) => {
            eprintln!("{} {}", tools::name(lang), tool.version);
            true
        }
        Err(why) => {
            eprintln!("skipped {}: {why}", tools::name(lang));
            false
        }
    }
}

fn request() -> ScriptRequest {
    ScriptRequest {
        method: "GET".into(),
        url: "https://api.test/users".into(),
        headers: json!([
            {"key": "Accept", "value": "text/plain", "enabled": true},
            {"key": "X-Old", "value": "1", "enabled": true},
        ]),
        body: String::new(),
    }
}

fn response() -> ScriptResponse {
    ScriptResponse {
        code: 200,
        status: "OK".into(),
        response_time: 12,
        headers: BTreeMap::from([("content-type".into(), "application/json".into())]),
        // Longer than an answer that goes through the pipe.
        body_text: json!({
            "data": {"id": 7, "name": "Zoë"},
            "items": [{"id": "a"}, {"id": "b"}],
            "pad": "x".repeat(20_000),
        })
        .to_string(),
    }
}

fn vars() -> BTreeMap<String, String> {
    BTreeMap::from([
        ("who".into(), "otto".into()),
        ("jwt_key".into(), "secret".into()),
        ("stored".into(), "{{stored}}".into()),
    ])
}

async fn pre(host: &ScriptHost, lang: ScriptLang, code: &str) -> (ScriptOutcome, Vec<String>) {
    host.run(lang, code, Phase::Pre(&request()), &vars()).await
}

async fn post(lang: ScriptLang, code: &str) -> ScriptOutcome {
    let response = response();
    shared()
        .run(lang, code, Phase::Post(&response), &vars())
        .await
        .0
}

/// `body` as the inside of a `main`, where the language has one.
fn main(lang: ScriptLang, body: &str) -> String {
    match lang {
        ScriptLang::Python => format!("from otto import pm\n\n\n\n{body}"),
        ScriptLang::Go => {
            format!("package main\n\nimport \"otto/pm\"\n\nfunc main() {{\n{body}\n}}\n")
        }
        ScriptLang::Java => format!(
            "import java.util.*;\n\npublic class Script {{\n  public static void main(String[] args) throws Exception {{\n\n{body}\n  }}\n}}\n"
        ),
        ScriptLang::Rust => format!("mod pm;\n\n\nfn main() {{\n\n{body}\n}}\n"),
        _ => format!("#!/bin/bash\n\n\n\n\n{body}"),
    }
}

/// The line of the first line of `body` in [`main`].
fn first_line(lang: ScriptLang) -> u32 {
    main(lang, "@").lines().position(|l| l == "@").unwrap() as u32 + 1
}

fn change(lang: ScriptLang) -> &'static str {
    match lang {
        ScriptLang::Python => {
            "pm.request.headers.upsert('accept', 'application/json')\n\
             pm.request.headers.add('X-New', pm.environment.get('who'))\n\
             pm.request.headers.remove('x-old')\n\
             pm.request.method = 'POST'\n\
             pm.request.url += '?page=2'\n\
             pm.request.body = {'a': 1}\n\
             pm.environment.set('seen', pm.request.headers.get('ACCEPT'))\n\
             pm.environment.unset('who')\n\
             assert pm.environment.get('nothing') is None and not pm.environment.has('who')\n\
             print('ready')"
        }
        ScriptLang::Shell => {
            "set -e\n\
             pm_header_set accept application/json\n\
             pm_header_add X-New \"$(pm_var_get who)\"\n\
             pm_header_remove x-old\n\
             pm_method_set POST\n\
             pm_url_set \"$(pm_url_get)?page=2\"\n\
             pm_body_set '{\"a\":1}'\n\
             pm_var_set seen \"$(pm_header_get ACCEPT)\"\n\
             pm_var_unset who\n\
             if pm_var_get nothing || pm_var_has who; then exit 5; fi\n\
             printf x | openssl dgst -sha256 >/dev/null\n\
             echo ready"
        }
        ScriptLang::Go => {
            "pm.Request.Headers.Upsert(\"accept\", \"application/json\")\n\
             pm.Request.Headers.Add(\"X-New\", pm.Environment.Get(\"who\"))\n\
             pm.Request.Headers.Remove(\"x-old\")\n\
             pm.Request.SetMethod(\"POST\")\n\
             pm.Request.SetURL(pm.Request.URL() + \"?page=2\")\n\
             pm.Request.SetBody(`{\"a\":1}`)\n\
             pm.Environment.Set(\"seen\", pm.Request.Headers.Get(\"ACCEPT\"))\n\
             pm.Environment.Unset(\"who\")\n\
             pm.Check(!pm.Environment.Has(\"who\"), \"still there\")\n\
             pm.Log(\"ready\")"
        }
        ScriptLang::Java => {
            "Pm.request.headers.upsert(\"accept\", \"application/json\");\n\
             Pm.request.headers.add(\"X-New\", Pm.environment.get(\"who\"));\n\
             Pm.request.headers.remove(\"x-old\");\n\
             Pm.request.method(\"POST\");\n\
             Pm.request.url(Pm.request.url() + \"?page=2\");\n\
             Pm.request.body(\"{\\\"a\\\":1}\");\n\
             Pm.environment.set(\"seen\", Pm.request.headers.get(\"ACCEPT\"));\n\
             Pm.environment.unset(\"who\");\n\
             Pm.check(!Pm.environment.has(\"who\"), \"still there\");\n\
             System.out.println(\"ready\");"
        }
        _ => {
            "pm::request::headers::upsert(\"accept\", \"application/json\");\n\
             pm::request::headers::add(\"X-New\", &pm::environment::get(\"who\").unwrap());\n\
             pm::request::headers::remove(\"x-old\");\n\
             pm::request::set_method(\"POST\");\n\
             pm::request::set_url(&format!(\"{}?page=2\", pm::request::url()));\n\
             pm::request::set_body(\"{\\\"a\\\":1}\");\n\
             pm::environment::set(\"seen\", &pm::request::headers::get(\"ACCEPT\").unwrap());\n\
             pm::environment::unset(\"who\");\n\
             assert!(!pm::environment::has(\"who\"));\n\
             println!(\"ready\");"
        }
    }
}

#[tokio::test]
async fn a_script_changes_the_request_and_the_variables() {
    for lang in LANGS {
        if !installed(lang).await {
            continue;
        }
        let (out, read) = pre(shared(), lang, &main(lang, change(lang))).await;
        assert_eq!(out.error, None, "{lang:?} {:?}", out.logs);
        let request = out.request.unwrap();
        assert_eq!(request.method, "POST", "{lang:?}");
        assert_eq!(request.url, "https://api.test/users?page=2", "{lang:?}");
        assert_eq!(request.body, r#"{"a":1}"#, "{lang:?}");
        assert_eq!(
            request.headers,
            json!([
                {"key": "Accept", "value": "application/json", "enabled": true},
                {"key": "X-New", "value": "otto", "enabled": true},
            ]),
            "{lang:?}"
        );
        assert_eq!(
            out.vars.get("seen").unwrap(),
            "application/json",
            "{lang:?}"
        );
        assert!(!out.vars.contains_key("who"), "{lang:?}");
        assert_eq!(out.logs, ["ready"], "{lang:?}");
        assert!(read.contains(&"who".to_string()), "{lang:?}");
    }
}

#[tokio::test]
async fn a_script_reads_the_response_and_tests_it() {
    for lang in LANGS {
        if !installed(lang).await {
            continue;
        }
        let body = match lang {
            ScriptLang::Python => {
                "data = pm.response.json()['data']\n\
                 pm.environment.set('id', data['id'])\n\
                 pm.environment.set('name', data['name'])\n\
                 pm.environment.set('type', pm.response.headers.get('Content-Type'))\n\
                 pm.test('is ok', lambda: pm.expect(pm.response.code).toBe(200))\n\
                 with pm.test('is gone'):\n    assert pm.response.code == 404, 'it is there'"
            }
            ScriptLang::Shell => {
                "pm_var_set id \"$(pm_response_json data.id)\"\n\
                 pm_var_set name \"$(pm_response_json data.name)\"\n\
                 pm_var_set type \"$(pm_response_header Content-Type)\"\n\
                 gone() { [ \"$(pm_response_code)\" = 404 ] || { echo 'it is there'; return 1; }; }\n\
                 pm_test 'is ok' [ \"$(pm_response_code)\" = 200 ]\n\
                 pm_test 'is gone' gone"
            }
            ScriptLang::Go => {
                "pm.Environment.Set(\"id\", pm.Response.JSON(\"data.id\"))\n\
                 pm.Environment.Set(\"name\", pm.Response.JSON(\"data.name\"))\n\
                 pm.Environment.Set(\"type\", pm.Response.Headers.Get(\"Content-Type\"))\n\
                 pm.Test(\"is ok\", func() { pm.Check(pm.Response.Code() == 200, \"not ok\") })\n\
                 pm.Test(\"is gone\", func() { pm.Check(pm.Response.Code() == 404, \"it is there\") })"
            }
            ScriptLang::Java => {
                "Pm.environment.set(\"id\", Pm.response.json(\"data.id\"));\n\
                 Pm.environment.set(\"name\", Pm.response.json(\"data.name\"));\n\
                 Pm.environment.set(\"type\", Pm.response.headers.get(\"Content-Type\"));\n\
                 Pm.test(\"is ok\", () -> Pm.check(Pm.response.code() == 200, \"not ok\"));\n\
                 Pm.test(\"is gone\", () -> Pm.check(Pm.response.code() == 404, \"it is there\"));"
            }
            _ => {
                "pm::environment::set(\"id\", &pm::response::json(\"data.id\").unwrap());\n\
                 pm::environment::set(\"name\", &pm::response::json(\"data.name\").unwrap());\n\
                 pm::environment::set(\"type\", &pm::response::headers::get(\"Content-Type\").unwrap());\n\
                 pm::test(\"is ok\", || assert_eq!(pm::response::code(), 200));\n\
                 pm::test(\"is gone\", || assert!(pm::response::code() == 404, \"it is there\"));"
            }
        };
        let out = post(lang, &main(lang, body)).await;
        assert_eq!(out.error, None, "{lang:?} {:?}", out.logs);
        assert_eq!(out.vars.get("id").unwrap(), "7", "{lang:?}");
        assert_eq!(out.vars.get("name").unwrap(), "Zoë", "{lang:?}");
        assert_eq!(
            out.vars.get("type").unwrap(),
            "application/json",
            "{lang:?}"
        );
        let tests: Vec<_> = out
            .tests
            .iter()
            .map(|t| (t.name.as_str(), t.passed, t.error.as_deref()))
            .collect();
        let expected = [
            ("is ok", true, None),
            ("is gone", false, Some("it is there")),
        ];
        assert_eq!(tests, expected, "{lang:?}");
        assert!(out.request.is_none());
    }
}

/// A text in the language's own quotes.
fn quoted(lang: ScriptLang, text: &str) -> String {
    match lang {
        ScriptLang::Shell => format!("'{}'", text.replace('\'', r"'\''")),
        // All of them read JSON's escapes for the characters of the examples.
        _ => json!(text).to_string(),
    }
}

#[tokio::test]
async fn every_language_signs_the_shared_examples() {
    let examples = include_str!("../../../../ui/src/lib/api/scriptCryptoVectors.json");
    let examples: Value = serde_json::from_str(examples).unwrap();
    let mut expected = Vec::new();
    for example in examples["jwt"].as_array().unwrap() {
        expected.push(example["token"].as_str().unwrap());
    }
    for example in examples["hmac_sha256"].as_array().unwrap() {
        expected.push(example["digest"].as_str().unwrap());
    }
    for lang in LANGS {
        if !installed(lang).await {
            continue;
        }
        let q = |text: &str| quoted(lang, text);
        let mut lines = Vec::new();
        for example in examples["jwt"].as_array().unwrap() {
            let claims = q(&example["claims"].to_string());
            let key = q(example["key"].as_str().unwrap());
            let options = example["options"].as_object().cloned().unwrap_or_default();
            let options = |one: &dyn Fn(&str, &Value) -> String| -> Vec<String> {
                options
                    .iter()
                    .map(|(name, value)| one(name, value))
                    .collect()
            };
            let bare = |value: &Value| value.as_str().map_or(value.to_string(), String::from);
            lines.push(match lang {
                ScriptLang::Python => {
                    let options = options(&|name, value| format!(", {name}={value}")).concat();
                    format!("print(pm.jwt.sign({claims}, {key}{options}))")
                }
                ScriptLang::Shell => {
                    let options =
                        options(&|name, value| format!(" {name}={}", bare(value))).concat();
                    format!("pm_jwt_sign {claims} {key}{options}")
                }
                ScriptLang::Go => {
                    let options = options(&|name, value| {
                        format!("{}{}: {value}", name[..1].to_uppercase(), &name[1..])
                    });
                    let options = options.join(", ");
                    format!("pm.Log(pm.JWT.Sign({claims}, {key}, pm.JWTOptions{{{options}}}))")
                }
                ScriptLang::Java => {
                    let options = options(&|name, value| format!("\"{name}\", {value}")).join(", ");
                    format!("Pm.log(Pm.jwt.sign({claims}, {key}, Map.of({options})));")
                }
                _ => {
                    let options =
                        options(&|name, value| format!("(\"{name}\", {}),", q(&bare(value))))
                            .concat();
                    format!("pm::log(pm::jwt::sign({claims}, {key}, &[{options}]));")
                }
            });
        }
        for example in examples["hmac_sha256"].as_array().unwrap() {
            let [text, key, encoding] =
                ["text", "key", "encoding"].map(|name| q(example[name].as_str().unwrap_or("hex")));
            lines.push(match lang {
                ScriptLang::Python => {
                    format!("print(pm.crypto.hmacSha256({text}, {key}, {encoding}))")
                }
                ScriptLang::Shell => format!("pm_hmac_sha256 {text} {key} {encoding}"),
                ScriptLang::Go => {
                    format!("pm.Log(pm.Crypto.HmacSha256({text}, {key}, {encoding}))")
                }
                ScriptLang::Java => {
                    format!("Pm.log(Pm.crypto.hmacSha256({text}, {key}, {encoding}));")
                }
                _ => format!("pm::log(pm::crypto::hmac_sha256({text}, {key}, {encoding}));"),
            });
        }
        let (out, _) = pre(shared(), lang, &main(lang, &lines.join("\n"))).await;
        assert_eq!(out.error, None, "{lang:?} {:?}", out.logs);
        assert_eq!(out.logs, expected, "{lang:?}");
    }
}

#[tokio::test]
async fn an_error_names_the_line_of_the_person() {
    for lang in LANGS {
        if !installed(lang).await {
            continue;
        }
        let at = first_line(lang) + 1;
        // Broken text, a key that is only a placeholder, a crash of its own,
        // and a library that is not part of the language.
        let (broken, keyless, crash, foreign) = match lang {
            ScriptLang::Python => (
                "x = 1\nif x\n",
                "x = 1\npm.jwt.sign({}, pm.environment.get('stored'))",
                "x = 1\nx / 0",
                "x = 1\nimport requests",
            ),
            ScriptLang::Shell => (
                "x=1\n)\n",
                "x=1\ntoken=$(pm_jwt_sign '{}' \"$(pm_var_get stored)\")\npm_header_set a b",
                "x=1\nno_such_command",
                "",
            ),
            ScriptLang::Go => (
                "x := 1\nx = = 2",
                "x := 1\npm.JWT.Sign(\"{}\", pm.Environment.Get(\"stored\")); _ = x",
                "var x []int\npm.Log(x[3])",
                "",
            ),
            ScriptLang::Java => (
                "int x = 1;\nx = = 2;",
                "int x = 1;\nPm.jwt.sign(\"{}\", Pm.environment.get(\"stored\"));",
                "int x = 0;\nx = 1 / x;",
                "int x = 1;\norg.json.JSONObject o;",
            ),
            _ => (
                "let x = 1;\nlet y = = 2;",
                "let x = 1;\npm::jwt::sign(\"{}\", &pm::environment::get(\"stored\").unwrap(), &[]);",
                "let x: Vec<i32> = vec![];\nprintln!(\"{}\", x[3]);",
                "let x = 1;\nuse serde::Serialize;",
            ),
        };
        for (what, body, says) in [
            ("broken", broken, ""),
            ("keyless", keyless, "has no key to sign with"),
            ("crash", crash, ""),
            ("foreign", foreign, "the standard library only"),
        ] {
            if body.is_empty() {
                continue;
            }
            let (out, _) = pre(shared(), lang, &main(lang, body)).await;
            let error = out.error.unwrap_or_default();
            eprintln!("{lang:?} {what}: {error}");
            assert!(
                error.contains(says) && !error.contains('/') || what == "crash",
                "{lang:?} {error}"
            );
            // A shell and a parser may notice it one line later.
            let line = out.error_line.unwrap_or(0);
            let slack = u32::from(what == "broken");
            assert!(
                (at..=at + slack).contains(&line),
                "{lang:?} {what} {line} {error}"
            );
        }
    }
}

#[tokio::test]
async fn an_import_go_does_not_have_is_named() {
    if !installed(ScriptLang::Go).await {
        return;
    }
    for name in ["github.com/a/b", "nowhere"] {
        let code = format!("package main\n\nimport _ \"{name}\"\n\nfunc main() {{}}\n");
        let (out, _) = pre(shared(), ScriptLang::Go, &code).await;
        let error = out.error.unwrap();
        assert!(
            error.contains("standard library only") && error.contains(name),
            "{error}"
        );
        assert_eq!(out.error_line, Some(3), "{error}");
    }
}

#[tokio::test]
async fn an_endless_loop_is_stopped() {
    let mut host = new_host(&shared().dir);
    host.dir = shared().dir.clone();
    host.time = Duration::from_millis(1500);
    for lang in LANGS {
        if !installed(lang).await {
            continue;
        }
        let body = match lang {
            ScriptLang::Python => "while True: pass",
            ScriptLang::Shell => "while :; do :; done",
            ScriptLang::Go => "pm.Log(1)\nfor {}",
            ScriptLang::Java => "while (true) {}",
            _ => "loop {}",
        };
        let code = main(lang, body);
        // Compiled first, so that only the run is timed.
        let started = std::time::Instant::now();
        let (out, _) = pre(&host, lang, &code).await;
        let error = out.error.unwrap();
        assert!(error.starts_with("stopped after"), "{lang:?} {error}");
        assert!(started.elapsed() < Duration::from_secs(60), "{lang:?}");
        assert!(process::left(&host.mark).is_empty(), "{lang:?}");
    }
}

/// Processes that end or enter another sandbox while Otto looks for a script's
/// are not taken for it: they would be killed with it.
#[test]
fn another_process_is_never_taken_for_a_script() {
    if !otto_sandbox::is_supported() {
        eprintln!("skipped: no sandbox on this system");
        return;
    }
    let until = std::time::Instant::now() + Duration::from_secs(4);
    let others: [&[&str]; 2] = [
        &["/usr/bin/true"],
        &[
            "/usr/bin/sandbox-exec",
            "-p",
            "(version 1)(allow default)(deny mach-lookup)",
            "/bin/sleep",
            "0.02",
        ],
    ];
    std::thread::scope(|threads| {
        for other in others.iter().cycle().take(4) {
            threads.spawn(move || {
                while std::time::Instant::now() < until {
                    let mut command = std::process::Command::new(other[0]);
                    command.args(&other[1..]).status().unwrap();
                }
            });
        }
        let (mut looks, mut wrong) = (0, 0);
        while std::time::Instant::now() < until {
            wrong += process::left("otto.script.run.nobody").len();
            looks += 1;
        }
        assert_eq!(wrong, 0, "in {looks} looks");
    });
}

/// Each test that looks for left processes has a mark of its own.
fn marked(name: &str) -> ScriptHost {
    let mut host = new_host(Path::new(name));
    host.dir = shared().dir.clone();
    host
}

#[tokio::test]
async fn what_a_shell_script_started_ends_with_it() {
    if !installed(ScriptLang::Shell).await {
        return;
    }
    let host = marked("left");
    // In its process group, in one of its own, and one that is waited for.
    let code = "sleep 300 &\nset -m\nsleep 301 &\necho started\n";
    let (out, _) = pre(&host, ScriptLang::Shell, code).await;
    assert_eq!((out.error, out.logs), (None, vec!["started".to_string()]));
    assert!(process::left(&host.mark).is_empty());

    // Also when the caller goes away.
    let slow = "#!/bin/zsh\nsleep 302 &\nsleep 303\n";
    let (request, vars) = (request(), vars());
    let run = host.run(ScriptLang::Shell, slow, Phase::Pre(&request), &vars);
    assert!(tokio::time::timeout(Duration::from_secs(1), run)
        .await
        .is_err());
    assert!(process::left(&host.mark).is_empty());
}

#[tokio::test]
async fn a_script_can_not_start_programs_unless_it_is_a_shell_script() {
    let host = marked("fork");
    for (lang, body) in [
        (ScriptLang::Python, "import subprocess\nsubprocess.run(['/bin/echo', 'started'])"),
        (
            ScriptLang::Java,
            "Pm.log(new String(new ProcessBuilder(\"/bin/echo\", \"started\").start().getInputStream().readAllBytes()));",
        ),
        (
            ScriptLang::Rust,
            "std::process::Command::new(\"/bin/echo\").arg(\"started\").status().unwrap();",
        ),
    ] {
        if installed(lang).await {
            let (out, _) = pre(&host, lang, &main(lang, body)).await;
            assert!(out.error.is_some(), "{lang:?} {:?}", out.logs);
            assert!(!out.logs.contains(&"started".to_string()), "{lang:?}");
        }
    }
}

#[tokio::test]
async fn a_script_reaches_neither_the_home_folder_nor_the_network() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let mut outside = tempfile::NamedTempFile::new().unwrap();
    outside.write_all(b"private").unwrap();
    let outside = outside.path().display().to_string();
    let home = std::env::var("HOME").unwrap();
    for lang in LANGS {
        if !installed(lang).await {
            continue;
        }
        let body = match lang {
            ScriptLang::Python => format!(
                "import os, socket\n\
                 def attempt(name, what):\n    try:\n        what()\n        print('REACHED', name)\n    except OSError:\n        print('refused')\n\
                 attempt('home', lambda: os.listdir('{home}'))\n\
                 attempt('stat', lambda: os.stat('{home}/Library/Keychains'))\n\
                 attempt('file', lambda: open('{outside}'))\n\
                 attempt('etc', lambda: open('/etc/passwd'))\n\
                 attempt('write', lambda: open('/private/tmp/otto-script-test', 'w'))\n\
                 attempt('net', lambda: socket.create_connection(('127.0.0.1', {port}), 2))\n\
                 open('own', 'w').write('fine')"
            ),
            ScriptLang::Shell => format!(
                "attempt() {{ if \"$@\" >/dev/null 2>&1; then echo \"REACHED $*\"; else echo refused; fi; }}\n\
                 attempt ls '{home}'\nattempt stat '{home}/Library/Keychains'\nattempt cat '{outside}'\nattempt cat /etc/passwd\n\
                 attempt touch /private/tmp/otto-script-test\nattempt nc -z -w 2 127.0.0.1 {port}\necho fine > own"
            ),
            ScriptLang::Go => format!(
                "attempt := func(name string, err error) {{ if err == nil {{ pm.Log(\"REACHED\", name) }} else {{ pm.Log(\"refused\") }} }}\n\
                 _, err := os.ReadDir(\"{home}\"); attempt(\"home\", err)\n\
                 _, err = os.Stat(\"{home}/Library/Keychains\"); attempt(\"stat\", err)\n\
                 _, err = os.ReadFile(\"{outside}\"); attempt(\"file\", err)\n\
                 _, err = os.ReadFile(\"/etc/passwd\"); attempt(\"etc\", err)\n\
                 attempt(\"write\", os.WriteFile(\"/private/tmp/otto-script-test\", nil, 0o600))\n\
                 _, err = net.Dial(\"tcp\", \"127.0.0.1:{port}\"); attempt(\"net\", err)\n\
                 pm.Check(os.WriteFile(\"own\", nil, 0o600) == nil, \"own\")"
            ),
            ScriptLang::Java => format!(
                "Object[][] all = {{\n\
                 {{\"home\", (Pm.Check) () -> java.nio.file.Files.list(java.nio.file.Path.of(\"{home}\"))}},\n\
                 {{\"stat\", (Pm.Check) () -> java.nio.file.Files.size(java.nio.file.Path.of(\"{home}/Library/Keychains\"))}},\n\
                 {{\"file\", (Pm.Check) () -> new java.io.FileInputStream(\"{outside}\")}},\n\
                 {{\"etc\", (Pm.Check) () -> new java.io.FileInputStream(\"/etc/passwd\")}},\n\
                 {{\"write\", (Pm.Check) () -> new java.io.FileOutputStream(\"/private/tmp/otto-script-test\")}},\n\
                 {{\"net\", (Pm.Check) () -> new java.net.Socket(\"127.0.0.1\", {port})}}}};\n\
                 for (Object[] one : all) {{ try {{ ((Pm.Check) one[1]).run(); Pm.log(\"REACHED \" + one[0]); }} catch (java.io.IOException e) {{ Pm.log(\"refused\"); }} }}\n\
                 new java.io.FileOutputStream(\"own\").write(1);"
            ),
            _ => format!(
                "let attempt = |name: &str, ok: bool| println!(\"{{}}\", if ok {{ format!(\"REACHED {{name}}\") }} else {{ \"refused\".into() }});\n\
                 attempt(\"home\", std::fs::read_dir(\"{home}\").is_ok());\n\
                 attempt(\"stat\", std::fs::metadata(\"{home}/Library/Keychains\").is_ok());\n\
                 attempt(\"file\", std::fs::read(\"{outside}\").is_ok());\n\
                 attempt(\"etc\", std::fs::read(\"/etc/passwd\").is_ok());\n\
                 attempt(\"write\", std::fs::write(\"/private/tmp/otto-script-test\", \"\").is_ok());\n\
                 attempt(\"net\", std::net::TcpStream::connect((\"127.0.0.1\", {port})).is_ok());\n\
                 std::fs::write(\"own\", \"fine\").unwrap();"
            ),
        };
        let mut code = main(lang, &body);
        if lang == ScriptLang::Go {
            code = code.replace(
                "import \"otto/pm\"",
                "import (\"net\"; \"os\"; \"otto/pm\")",
            );
        }
        let (out, _) = pre(shared(), lang, &code).await;
        assert_eq!(out.error, None, "{lang:?} {:?}", out.logs);
        assert_eq!(out.logs, ["refused"; 6], "{lang:?}");
        assert!(listener.accept().is_err(), "{lang:?} connected");
    }
    assert!(!Path::new("/private/tmp/otto-script-test").exists());
}

/// It can't end another program or read its environment. (What a program was
/// started with is open to every process of the person, sandbox or not.)
#[tokio::test]
async fn a_script_reaches_no_other_process() {
    if !installed(ScriptLang::Python).await {
        return;
    }
    let mut other = std::process::Command::new("/bin/sleep")
        .arg("30")
        .env("OTTO_TEST_VALUE", "private")
        .spawn()
        .unwrap();
    let pid = other.id();
    let body = format!(
        "import ctypes, os\n\
         try:\n    os.kill({pid}, 9)\n    print('REACHED kill')\nexcept OSError:\n    print('refused')\n\
         c = ctypes.CDLL(None)\n\
         room = ctypes.create_string_buffer(65536)\n\
         size = ctypes.c_size_t(65536)\n\
         c.sysctl((ctypes.c_int * 3)(1, 49, {pid}), 3, room, ctypes.byref(size), None, 0)\n\
         print('REACHED environment' if b'private' in room.raw else 'refused')"
    );
    let (out, _) = pre(
        shared(),
        ScriptLang::Python,
        &main(ScriptLang::Python, &body),
    )
    .await;
    let still_there = other.try_wait().unwrap().is_none();
    let _ = other.kill();
    let _ = other.wait();
    assert_eq!(
        (out.error, out.logs),
        (None, vec!["refused".to_string(); 2])
    );
    assert!(still_there);
    let start = "/bin/launchctl print system >/dev/null 2>&1 && echo REACHED\ntrue";
    let (out, _) = pre(shared(), ScriptLang::Shell, start).await;
    assert!(out.logs.is_empty(), "{:?}", out.logs);
}

#[tokio::test]
async fn too_much_memory_or_output_or_disk_stops_a_script() {
    if !installed(ScriptLang::Python).await {
        return;
    }
    for (body, says) in [
        ("x = []\nwhile True: x.append(bytearray(b'x' * 10_000_000))", "of memory"),
        ("while True: print('x' * 100_000)", "wrote more than 32 MiB"),
        (
            "for n in range(9999):\n    open(f'f{n}', 'wb').write(b'x' * 8_000_000)\n    import time; time.sleep(0.05)",
            "to its folder",
        ),
        // Files without a byte take room too.
        (
            "for n in range(9_999_999): open(f'f{n}', 'w').close()",
            "to its folder",
        ),
    ] {
        let (out, _) = pre(shared(), ScriptLang::Python, &main(ScriptLang::Python, body)).await;
        let error = out.error.unwrap_or_default();
        assert!(error.contains(says), "{error}");
    }
}

#[tokio::test]
async fn a_missing_tool_is_said_in_one_sentence() {
    let dir = tempfile::tempdir().unwrap();
    let host = ScriptHost::new(dir.path(), Arc::new(NoTools), Arc::new(Kept::default()));
    for (lang, says) in [
        (ScriptLang::Python, "has no Python (python3)"),
        (ScriptLang::Go, "has no Go (go)"),
        (ScriptLang::Java, "has no Java development kit (javac)"),
        (ScriptLang::Rust, "has no Rust (rustc)"),
    ] {
        let (out, _) = pre(&host, lang, "x").await;
        let error = out.error.unwrap();
        assert!(
            error.contains(says) && error.contains("in the IDE"),
            "{error}"
        );
        assert_eq!(out.request.unwrap().url, request().url);
    }
}

#[tokio::test]
async fn a_compiled_script_is_kept() {
    if !installed(ScriptLang::Go).await {
        return;
    }
    let code = main(ScriptLang::Go, "pm.Log(\"kept\")");
    let count = || std::fs::read_dir(shared().dir.join("compiled")).map_or(0, Iterator::count);
    assert_eq!(pre(shared(), ScriptLang::Go, &code).await.0.error, None);
    assert!(count() > 0);
    let started = std::time::Instant::now();
    assert_eq!(pre(shared(), ScriptLang::Go, &code).await.0.logs, ["kept"]);
    eprintln!("a kept script took {:?}", started.elapsed());
}

/// The program of `code` in the cache.
async fn entry_of(host: &ScriptHost, lang: ScriptLang, code: &str) -> PathBuf {
    let tool = host.tool(lang).await.unwrap();
    host.entry(lang, &tool, code)
}

#[tokio::test]
async fn a_program_that_was_changed_is_compiled_again() {
    for lang in [ScriptLang::Go, ScriptLang::Java] {
        if !installed(lang).await {
            continue;
        }
        let run = |text| {
            let code = main(lang, &log(lang, text));
            async move { (pre(shared(), lang, &code).await.0, code) }
        };
        let (out, mine) = run("mine").await;
        assert_eq!((out.error, out.logs), (None, vec!["mine".to_string()]));
        let (_, other) = run("other").await;
        let mine = entry_of(shared(), lang, &mine).await;
        let other = entry_of(shared(), lang, &other).await;
        let program = match lang {
            ScriptLang::Java => "Script.class",
            _ => "script",
        };
        // Another program in its place, one byte more, and none at all.
        let damages: [&dyn Fn(); 3] = [
            &|| {
                std::fs::copy(other.join(program), mine.join(program)).unwrap();
            },
            &|| {
                let file = std::fs::OpenOptions::new()
                    .append(true)
                    .open(mine.join(program));
                file.unwrap().write_all(b"x").unwrap();
            },
            &|| std::fs::remove_file(mine.join(program)).unwrap(),
        ];
        for damage in damages {
            assert!(shared().is_ready(&mine).await);
            damage();
            assert!(!shared().is_ready(&mine).await);
            assert_eq!(run("mine").await.0.logs, ["mine"], "{lang:?}");
        }
        // A file beside it counts too.
        std::fs::write(mine.join("Extra.class"), "x").unwrap();
        assert!(!shared().is_ready(&mine).await);
    }
}

/// What a program is compared with is in the database: nothing beside the
/// program says whether it is the right one.
#[tokio::test]
async fn a_program_is_compared_with_its_digest_in_the_database() {
    if !installed(ScriptLang::Go).await {
        return;
    }
    let lang = ScriptLang::Go;
    let pool = DbPool::connect("sqlite::memory:").await.unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    let repo = ApiClientRepo::new(pool);
    let dir = tempfile::tempdir().unwrap();
    let start = || ScriptHost::new(dir.path(), Arc::new(OnPath), Arc::new(repo.clone()));
    let compiles = |host: &ScriptHost| host.compiles.load(Ordering::SeqCst);

    let host = start();
    let (mine, other) = (
        main(lang, "pm.Log(\"mine\")"),
        main(lang, "pm.Log(\"other\")"),
    );
    for code in [&mine, &other, &mine] {
        assert_eq!(pre(&host, lang, code).await.0.error, None);
    }
    assert_eq!(compiles(&host), 2);
    let entry = entry_of(&host, lang, &mine).await;
    let known = repo.script_program(&cache::name(&entry)).await.unwrap();
    assert_eq!(known, cache::digest(&entry).ok());

    // After a restart it is still the one that was compiled.
    let host = start();
    assert_eq!(pre(&host, lang, &mine).await.0.logs, ["mine"]);
    assert_eq!(compiles(&host), 0);
    // The whole folder of another program in its place: never run.
    std::fs::remove_dir_all(&entry).unwrap();
    std::fs::rename(entry_of(&host, lang, &other).await, &entry).unwrap();
    assert_eq!(pre(&host, lang, &mine).await.0.logs, ["mine"]);
    assert_eq!(compiles(&host), 1);
    // One the database does not know is not run either.
    repo.forget_script_programs(&[]).await.unwrap();
    assert_eq!(pre(&host, lang, &mine).await.0.logs, ["mine"]);
    assert_eq!(compiles(&host), 2);
    // And one that is gone is forgotten.
    std::fs::remove_dir_all(&entry).unwrap();
    host.trim().await;
    assert_eq!(
        repo.script_program(&cache::name(&entry)).await.unwrap(),
        None
    );
}

#[test]
fn another_tool_or_processor_compiles_again() {
    let dir = tempfile::tempdir().unwrap();
    let program = dir.path().join("tool");
    std::fs::write(&program, "one").unwrap();
    let tool = Tool {
        program: program.clone(),
        version: "1.2.3".into(),
        ..Tool::default()
    };
    let host = new_host(dir.path());
    let entry = || host.entry_on("one", ScriptLang::Go, &tool, "code");
    let first = entry();
    assert_eq!(first, entry());
    assert_ne!(first, host.entry_on("two", ScriptLang::Go, &tool, "code"));
    // The same path and version, another build: by its time, then its size.
    let file = std::fs::File::options().write(true).open(&program).unwrap();
    let time = file.metadata().unwrap().modified().unwrap();
    file.set_modified(time + Duration::from_secs(1)).unwrap();
    assert_ne!(first, entry());
    file.set_modified(time).unwrap();
    assert_eq!(first, entry());
    file.set_len(4).unwrap();
    file.set_modified(time).unwrap();
    assert_ne!(first, entry());
}

/// A compile that breaks off does not leave the script "Compiling" for ever.
#[tokio::test]
async fn a_compile_that_breaks_off_can_be_asked_for_again() {
    let entry = PathBuf::from("breaks off");
    shared()
        .programs()
        .insert(entry.clone(), Program::Compiling);
    let over = NoLonger(shared(), entry.clone());
    let task = tokio::spawn(async move {
        let _over = over;
        panic!("on purpose");
    });
    assert!(task.await.is_err());
    assert!(shared().programs().get(&entry).is_none());
}

/// Sends that come while a script compiles wait for that one compile, also
/// when it fails.
#[tokio::test]
async fn a_script_is_compiled_once_whoever_asks() {
    if !installed(ScriptLang::Go).await {
        return;
    }
    static ONE: OnceLock<(tempfile::TempDir, ScriptHost)> = OnceLock::new();
    let (_, host) = ONE.get_or_init(|| {
        let dir = tempfile::tempdir().unwrap();
        let host = new_host(dir.path());
        (dir, host)
    });
    let lang = ScriptLang::Go;
    for (body, error) in [
        ("pm.Log(\"once\")", None),
        ("pm.Log(nothing)", Some(first_line(lang))),
    ] {
        let code = main(lang, body);
        let before = host.compiles.load(Ordering::SeqCst);
        assert!(matches!(
            host.prepare(lang, &code).await,
            Program::Compiling
        ));
        let sends = (0..3).map(|_| pre(host, lang, &code));
        for (out, _) in futures_util::future::join_all(sends).await {
            assert_eq!(out.error_line, error, "{:?}", out.error);
            // The log of a send has what the compiler said, whoever started it.
            assert!(!out.logs.is_empty());
        }
        let end = host
            .prepare_within(lang, &code, Duration::from_secs(5))
            .await;
        match error {
            None => assert!(matches!(end, Program::Ready)),
            Some(_) => assert!(matches!(end, Program::Failed(_))),
        }
        assert_eq!(host.compiles.load(Ordering::SeqCst) - before, 1);
    }
}

/// The examples an agent reads.
#[tokio::test]
async fn the_examples_for_agents_run() {
    for (lang, code) in crate::saved_parts::how::SCRIPTS {
        if lang == ScriptLang::Js || !installed(lang).await {
            continue;
        }
        let (out, _) = pre(shared(), lang, code).await;
        assert_eq!(out.error, None, "{lang:?} {:?}", out.logs);
        let headers = out.request.unwrap().headers;
        let set = |row: &Value| row["key"] == "X-Id" && row["value"] == "42";
        assert!(
            headers.as_array().unwrap().iter().any(set),
            "{lang:?} {headers}"
        );
    }
}

/// From the start of a run to its end, for a script that does nothing. Run it
/// alone: cargo test -p otto-apiclient --lib how_long -- --ignored --nocapture
#[tokio::test]
#[ignore = "a measurement"]
async fn how_long_a_script_takes() {
    for lang in LANGS {
        if !installed(lang).await {
            continue;
        }
        let dir = tempfile::tempdir().unwrap();
        let host = new_host(dir.path());
        let mut took = Vec::new();
        // The first ever, another text, and that one again, three times.
        for body in ["one", "two", "two", "two", "two"] {
            let code = main(lang, &log(lang, body));
            let started = std::time::Instant::now();
            assert_eq!(pre(&host, lang, &code).await.0.error, None);
            took.push(started.elapsed().as_millis());
        }
        eprintln!("{lang:?} ms: {took:?}");
    }
}

fn log(lang: ScriptLang, text: &str) -> String {
    match lang {
        ScriptLang::Python => format!("print({text:?})"),
        ScriptLang::Shell => format!("echo {text}"),
        ScriptLang::Go => format!("pm.Log({text:?})"),
        ScriptLang::Java => format!("System.out.println({text:?});"),
        _ => format!("println!({text:?});"),
    }
}

#[tokio::test]
async fn zsh_runs_and_another_shell_is_refused() {
    if !installed(ScriptLang::Shell).await {
        return;
    }
    let code =
        "#!/usr/bin/env zsh\npm_var_set v \"$ZSH_VERSION\"\nx=$(pm_jwt_sign '{}' '')\necho on\n";
    let (out, _) = pre(shared(), ScriptLang::Shell, code).await;
    assert!(!out.vars["v"].is_empty());
    assert_eq!(out.error_line, Some(3), "{:?} {:?}", out.error, out.logs);
    let (out, _) = pre(shared(), ScriptLang::Shell, "#!/usr/bin/fish\necho").await;
    assert!(out.error.unwrap().contains("not in “fish”"));
}

/// The examples the page offers ("Insert example") run as they are.
#[tokio::test]
async fn the_examples_of_the_page_run() {
    let page = include_str!("../../../../ui/src/modules/api/saved/scriptExamples.ts");
    let request = ScriptRequest {
        body: "a body".into(),
        ..request()
    };
    let mut response = response();
    response.body_text = r#"{"token":"abc"}"#.into();
    let vars = BTreeMap::from([
        ("jwt_key".to_string(), "secret".to_string()),
        ("signing_key".to_string(), "secret".to_string()),
    ]);
    for lang in LANGS {
        if !installed(lang).await {
            continue;
        }
        let start = format!("\n  {}: of([", lang.as_str());
        let (_, rest) = page.split_once(&start).expect("examples of this language");
        let (own, _) = rest.split_once("\n  ]),").unwrap();
        let codes: Vec<&str> = own.split('`').skip(1).step_by(2).collect();
        let [token, body, variable, status, keep] = codes[..] else {
            panic!("{lang:?} has {} examples", codes.len());
        };
        let run = |code, phase| shared().run(lang, code, phase, &vars);
        let header = |out: &ScriptOutcome, name: &str| {
            let rows = out
                .request
                .as_ref()
                .unwrap()
                .headers
                .as_array()
                .cloned()
                .unwrap();
            let row = rows
                .into_iter()
                .find(|row| row["key"] == name)
                .unwrap_or_default();
            row["value"].as_str().unwrap_or_default().to_string()
        };
        let (out, _) = run(token, Phase::Pre(&request)).await;
        let sent = header(&out, "Authorization");
        assert_eq!(out.error, None, "{lang:?} {:?}", out.logs);
        assert!(
            sent.starts_with("Bearer ey") && sent.matches('.').count() == 2,
            "{sent}"
        );
        let (out, _) = run(body, Phase::Pre(&request)).await;
        let expected = crate::jwt::hmac_sign("HS256", b"secret", b"a body").unwrap();
        assert_eq!(
            header(&out, "X-Signature"),
            hex::encode(expected),
            "{lang:?} {:?}",
            out.error
        );
        let (out, _) = run(variable, Phase::Pre(&request)).await;
        assert_eq!(
            out.vars.get("order_id").map(String::as_str),
            Some("42"),
            "{lang:?}"
        );
        let (out, _) = run(status, Phase::Post(&response)).await;
        assert!(
            out.error.is_none() && out.tests.len() == 1 && out.tests[0].passed,
            "{lang:?}"
        );
        let (out, _) = run(keep, Phase::Post(&response)).await;
        assert_eq!(
            out.vars.get("token").map(String::as_str),
            Some("abc"),
            "{lang:?}"
        );
    }
}

fn set_test_host() {
    let dir = shared().dir.parent().unwrap();
    let _ = HOST.set(new_host(dir));
}

/// For the tests of what calls a script: scripts in `lang` run here.
pub(crate) async fn test_host(lang: ScriptLang) -> bool {
    set_test_host();
    installed(lang).await
}

/// Everything around a run: who may, and what a person approved.
mod access {
    use axum::body::{to_bytes, Body};
    use axum::extract::Extension;
    use axum::http::{Request, StatusCode};
    use otto_core::auth::{with_request_credential, AuthContext, RequestCredential};
    use otto_core::domain::{Connection, User};
    use otto_core::event::Event;
    use otto_core::secrets::SecretStore;
    use otto_core::{Error, Result};
    use otto_state::{ApiClientRepo, DbPool};
    use tower::ServiceExt;

    use super::*;

    struct NoSecrets;

    impl SecretStore for NoSecrets {
        fn put(&self, _: &str, _: &str) -> Result<()> {
            Ok(())
        }
        fn get(&self, _: &str) -> Result<Option<String>> {
            Ok(None)
        }
        fn delete(&self, _: &str) -> Result<()> {
            Ok(())
        }
    }

    /// Everybody but `guest` edits `w`.
    #[derive(Clone)]
    struct Desk {
        pool: DbPool,
        secrets: Arc<dyn SecretStore>,
    }

    #[async_trait::async_trait]
    impl ApiClientCtx for Desk {
        fn clone_arc(&self) -> Arc<dyn ApiClientCtx> {
            Arc::new(self.clone())
        }
        fn repo(&self) -> ApiClientRepo {
            ApiClientRepo::new(self.pool.clone())
        }
        fn secrets(&self) -> &Arc<dyn SecretStore> {
            &self.secrets
        }
        async fn workspace_settings(&self, _: &Id) -> Option<Value> {
            None
        }
        async fn require_editor(&self, user: &User, _: &Id) -> Result<()> {
            match user.username.as_str() {
                "guest" => Err(Error::Forbidden("no role in this workspace".into())),
                _ => Ok(()),
            }
        }
        async fn tunnel_connection(
            &self,
            _: &Id,
            _: &Id,
        ) -> std::result::Result<Connection, String> {
            Err("no tunnels here".into())
        }
        fn broadcast(&self, _: Event) {}
        fn park_body(&self, _: &Id, _: &Id, _: Option<String>, _: Vec<u8>) -> Id {
            Id::new()
        }
    }

    async fn desk() -> Desk {
        set_test_host();
        let pool = DbPool::connect("sqlite::memory:").await.unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        for (id, root) in [("boss", 1), ("mate", 0), ("guest", 0), ("reader", 0)] {
            sqlx::query(
                "INSERT INTO users (id, username, display_name, password_hash, is_root, disabled, created_at) \
                 VALUES (?, ?, ?, '', ?, 0, '2026-01-01T00:00:00Z')",
            )
            .bind(id)
            .bind(id)
            .bind(id)
            .bind(root)
            .execute(&pool)
            .await
            .unwrap();
        }
        for (id, level) in [("mate", "edit"), ("guest", "edit"), ("reader", "view")] {
            sqlx::query(
                "INSERT INTO user_feature_grants (user_id, feature, capability) VALUES (?, 'agents', ?)",
            )
            .bind(id)
            .bind(level)
            .execute(&pool)
            .await
            .unwrap();
        }
        Desk {
            pool,
            secrets: Arc::new(NoSecrets),
        }
    }

    async fn user(desk: &Desk, id: &str) -> User {
        let users = otto_state::UsersRepo::new(desk.pool.clone());
        users.get(&id.to_string()).await.unwrap()
    }

    async fn call(
        desk: &Desk,
        who: &str,
        agent: bool,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        // "boss as mate": an admin who acts as another person.
        let (real, who) = who.split_once(" as ").unwrap_or((who, who));
        let auth = AuthContext {
            real_user: user(desk, real).await,
            effective_user: user(desk, who).await,
            scope: None,
            mcp_only: false,
            mcp_scope: None,
            mcp_internal: false,
            mcp_session_id: None,
            managed_session_id: agent.then(|| "s".into()),
            device_id: None,
        };
        let app = http::api_router(desk.clone_arc()).layer(Extension(auth));
        let uri = format!("/workspaces/w/api-client/scripts/{path}");
        let request = Request::builder()
            .uri(uri)
            .header("content-type", "application/json");
        let request = match body {
            Value::Null => request.body(Body::empty()),
            body => request.method("POST").body(Body::from(body.to_string())),
        };
        let credential = RequestCredential {
            agent,
            root_withheld: false,
        };
        let answer = with_request_credential(credential, app.oneshot(request.unwrap())).await;
        let answer = answer.unwrap();
        let status = answer.status();
        let body = to_bytes(answer.into_body(), 1 << 20).await.unwrap();
        (status, serde_json::from_slice(&body).unwrap_or_default())
    }

    fn run(code: &str, approve: bool) -> Value {
        json!({
            "phase": "pre", "lang": "shell", "code": code, "vars": {"a": "1"},
            "request": request(), "approve": approve,
        })
    }

    #[tokio::test]
    async fn a_script_runs_once_this_person_approved_exactly_its_text() {
        let desk = desk().await;
        let code = "pm_var_set a 2";
        let (status, body) = call(&desk, "mate", false, "run", run(code, false)).await;
        assert_eq!(status, StatusCode::CONFLICT, "{body}");
        assert!(
            body["message"]
                .as_str()
                .unwrap()
                .contains("needs_confirm=script"),
            "{body}"
        );

        // An agent can't give the approval, not even for its own person.
        for path in ["run", "approve"] {
            let (status, _) = call(&desk, "mate", true, path, run(code, true)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
        }
        assert_eq!(
            call(&desk, "mate", false, "approve", run(code, false))
                .await
                .0,
            204
        );
        if !installed(ScriptLang::Shell).await {
            return;
        }
        // From now on, also for this person's agent.
        for agent in [false, true] {
            let (status, body) = call(&desk, "mate", agent, "run", run(code, false)).await;
            assert_eq!(
                (status, &body["vars"]["a"]),
                (StatusCode::OK, &json!("2")),
                "{body}"
            );
        }
        // Not another text, language or person.
        let (status, _) = call(&desk, "mate", false, "run", run("pm_var_set a 3", false)).await;
        assert_eq!(status, StatusCode::CONFLICT);
        let mut python = run(code, false);
        python["lang"] = json!("python");
        assert_eq!(call(&desk, "mate", false, "run", python).await.0, 409);
        assert_eq!(
            call(&desk, "boss", false, "run", run(code, false)).await.0,
            409
        );
    }

    #[tokio::test]
    async fn nobody_approves_for_another_person() {
        let desk = desk().await;
        let code = "pm_var_set a 9";
        for path in ["run", "approve"] {
            let (status, body) = call(&desk, "boss as mate", false, path, run(code, true)).await;
            assert_eq!(status, StatusCode::FORBIDDEN, "{path}");
            let message = body["message"].as_str().unwrap();
            assert!(message.contains("for another person"), "{message}");
        }
        // Nothing was kept, for neither of them.
        for who in ["mate", "boss", "boss as mate"] {
            let (status, _) = call(&desk, who, false, "run", run(code, false)).await;
            assert_eq!(status, StatusCode::CONFLICT, "{who}");
        }
        // What mate approved runs for who acts as mate.
        call(&desk, "mate", false, "approve", run(code, false)).await;
        if installed(ScriptLang::Shell).await {
            let (status, _) = call(&desk, "boss as mate", false, "run", run(code, false)).await;
            assert_eq!(status, StatusCode::OK);
        }
    }

    #[tokio::test]
    async fn only_who_may_open_a_shell_session_runs_one() {
        let desk = desk().await;
        for who in ["guest", "reader"] {
            for path in ["run", "approve", "compile"] {
                let (status, _) = call(&desk, who, false, path, run("true", true)).await;
                assert_eq!(status, StatusCode::FORBIDDEN, "{who} {path}");
            }
        }
        let (status, body) = call(&desk, "reader", false, "languages", Value::Null).await;
        assert_eq!((status, &body["allowed"]), (StatusCode::OK, &json!(false)));
        assert!(body["reason"].as_str().unwrap().contains("shell session"));
        let (_, body) = call(&desk, "mate", false, "languages", Value::Null).await;
        assert_eq!(
            (
                &body["allowed"],
                body["languages"].as_array().unwrap().len()
            ),
            (&json!(true), 5)
        );
        for (lang, status) in [("js", 400), ("perl", 400)] {
            let body = json!({"lang": lang, "code": "x"});
            assert_eq!(
                call(&desk, "mate", false, "approve", body).await.0,
                status,
                "{lang}"
            );
        }
        let body = json!({"lang": "shell", "code": "x".repeat(MOST_CODE + 1)});
        assert_eq!(call(&desk, "mate", false, "approve", body).await.0, 400);
    }

    /// The page stops a send by closing its connection.
    #[tokio::test]
    async fn a_closed_connection_ends_the_script() {
        use tokio::io::AsyncWriteExt;
        let desk = desk().await;
        if !installed(ScriptLang::Shell).await {
            return;
        }
        let auth = AuthContext {
            real_user: user(&desk, "mate").await,
            effective_user: user(&desk, "mate").await,
            scope: None,
            mcp_only: false,
            mcp_scope: None,
            mcp_internal: false,
            mcp_session_id: None,
            managed_session_id: None,
            device_id: None,
        };
        let code = "/bin/sleep 8.125";
        rights::approve(&desk, &"mate".to_string(), ScriptLang::Shell, code)
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = listener.local_addr().unwrap();
        let app = http::api_router(desk.clone_arc()).layer(Extension(auth));
        tokio::spawn(async move { axum::serve(listener, app).await });
        let runs = || {
            let mut look = std::process::Command::new("/usr/bin/pgrep");
            look.args(["-f", "^/bin/sleep 8.125"])
                .stdout(std::process::Stdio::null());
            look.status().unwrap().success()
        };
        let until = |wanted: bool| async move {
            for _ in 0..60 {
                if runs() == wanted {
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            false
        };
        let body = run(code, false).to_string();
        let mut page = tokio::net::TcpStream::connect(at).await.unwrap();
        let head = format!(
            "POST /workspaces/w/api-client/scripts/run HTTP/1.1\r\nhost: x\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}",
            body.len()
        );
        page.write_all(head.as_bytes()).await.unwrap();
        assert!(until(true).await, "it started");
        drop(page);
        assert!(until(false).await, "it ended");
    }

    /// A send, an automation or an agent's call: nobody is asked.
    #[tokio::test]
    async fn a_send_stops_at_a_script_nobody_approved() {
        let desk = desk().await;
        let (wid, mate, reader) = ("w".to_string(), "mate".to_string(), "reader".to_string());
        let request = request();
        let code = "no_such_command";
        let send = |actor| {
            let runner = ScriptRunner::new(&desk, &wid, actor);
            let (request, vars) = (request.clone(), vars());
            async move {
                let phase = Phase::Pre(&request);
                runner.run(ScriptLang::Shell, code, phase, &vars).await.0
            }
        };
        let error = send(&mate).await.error.unwrap();
        assert!(error.contains("mate has not approved it yet"), "{error}");
        rights::approve(&desk, &reader, ScriptLang::Shell, code)
            .await
            .unwrap();
        let error = send(&reader).await.error.unwrap();
        assert!(
            error.contains("the right to start a shell session"),
            "{error}"
        );
        rights::approve(&desk, &mate, ScriptLang::Shell, code)
            .await
            .unwrap();
        if installed(ScriptLang::Shell).await {
            let error = send(&mate).await.error.unwrap();
            assert!(error.starts_with("line 1: "), "{error}");
        }
    }

    #[tokio::test]
    async fn a_program_is_compiled_before_it_is_needed() {
        let desk = desk().await;
        if !installed(ScriptLang::Rust).await {
            return;
        }
        for (code, end) in [
            ("mod pm;\nfn main() {}", "ready"),
            ("mod pm;\nfn main() { x }", "failed"),
        ] {
            let body = json!({"lang": "rust", "code": code});
            let (_, state) = call(&desk, "mate", false, "compile", body.clone()).await;
            assert_eq!(state["state"], "needs_approval");
            call(&desk, "mate", false, "approve", body.clone()).await;
            let mut states = Vec::new();
            loop {
                let (_, state) = call(&desk, "mate", false, "compile", body.clone()).await;
                states.push(state["state"].as_str().unwrap().to_string());
                if state["state"] != "compiling" {
                    if end == "failed" {
                        assert_eq!(state["error_line"], 2, "{state}");
                    }
                    break;
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            assert_eq!(
                (states[0].as_str(), states.last().unwrap().as_str()),
                ("compiling", end)
            );
        }
    }

    /// An agent reads how its script compiled, once a person approved the text.
    #[tokio::test]
    async fn an_agent_that_saves_a_script_reads_its_program() {
        let desk = desk().await;
        if !installed(ScriptLang::Go).await {
            return;
        }
        let mate = user(&desk, "mate").await;
        let (wid, go) = ("w".to_string(), ScriptLang::Go);
        let saved = |lang, code: &'static str| {
            let (desk, wid, mate) = (&desk, &wid, &mate);
            async move {
                let program = http::saved_by_agent(desk, wid, mate, lang, code).await;
                serde_json::to_value(program.unwrap()).unwrap()
            }
        };
        let (good, bad) = (
            "package main\n\nfunc main() {}",
            "package main\n\nfunc main() { x }",
        );
        for code in [good, bad] {
            let program = saved(go, code).await;
            assert_eq!(program["state"], "needs_approval", "{program}");
            assert!(program["error"].as_str().unwrap().contains("approved"));
        }
        assert!(
            !host()
                .unwrap()
                .is_ready(&entry_of(host().unwrap(), go, good).await)
                .await
        );
        for code in [good, bad] {
            rights::approve(&desk, &mate.id, go, code).await.unwrap();
        }
        assert_eq!(saved(go, good).await["state"], "ready");
        let program = saved(go, bad).await;
        assert_eq!(
            (&program["state"], &program["error_line"]),
            (&json!("failed"), &json!(3))
        );
        assert_eq!(saved(ScriptLang::Python, "x").await, Value::Null);
        let reader = user(&desk, "reader").await;
        let program = http::saved_by_agent(&desk, &wid, &reader, go, good)
            .await
            .unwrap();
        let program = serde_json::to_value(program).unwrap();
        assert_eq!(program["state"], "failed");
        assert!(program["error"].as_str().unwrap().contains("shell session"));
    }
}
