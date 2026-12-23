//! What each driver does with `otto_core::economy::Tuning`: a copy of a
//! conversation keeps its own rights, the common start of a prompt is marked
//! for the cache once, and nothing asked for changes nothing.

use otto_agent_protocol::acp::AcpDriver;
use otto_agent_protocol::claude::ClaudeDriver;
use otto_agent_protocol::codex::CodexDriver;
use otto_agent_protocol::pi::PiDriver;
use otto_agent_protocol::{DriverEvent, DriverStep, LaunchContext, StructuredDriver};
use otto_core::agent_runtime::{RuntimeAccessMode, RuntimePromptReq};
use otto_core::economy::{CacheLifetime, Tuning};
use serde_json::{json, Value};

fn ctx(resume: Option<&str>, access_mode: RuntimeAccessMode) -> LaunchContext {
    LaunchContext {
        mcp_servers: Vec::new(),
        session_id: "s".into(),
        cwd: "/w".into(),
        model: None,
        resume: resume.map(str::to_string),
        sandboxed: false,
        access_mode,
    }
}

fn copy_of(source: &str) -> Tuning {
    Tuning {
        cache: Some(CacheLifetime::Short),
        context_limit: Some(200_000),
        fork: Some(source.into()),
    }
}

fn parse(step: &DriverStep, i: usize) -> Value {
    serde_json::from_str(&step.writes[i]).unwrap()
}

fn after<'a>(args: &'a [String], flag: &str) -> Option<&'a str> {
    let at = args.iter().position(|a| a == flag)?;
    args.get(at + 1).map(String::as_str)
}

/// The request with which `driver` opens its Codex thread.
fn opened(driver: &mut CodexDriver, ctx: &LaunchContext) -> Value {
    driver.launch(ctx);
    let init = parse(&driver.start(ctx), 0);
    let step = driver.on_line(&json!({"id": init["id"], "result": {}}).to_string());
    parse(&step, 1)
}

#[test]
fn a_claude_copy_gets_its_own_id_and_the_rights_of_its_own_thread() {
    for mode in [
        RuntimeAccessMode::ApprovalRequired,
        RuntimeAccessMode::FullAccess,
    ] {
        let plain = ClaudeDriver::new().launch(&ctx(None, mode));
        let mut driver = ClaudeDriver::new();
        driver.tune(&copy_of("source"));
        let copy = driver.launch(&ctx(None, mode));
        assert_eq!(after(&copy.args, "--resume"), Some("source"));
        assert!(copy.args.contains(&"--fork-session".to_string()));
        let own = after(&copy.args, "--session-id").unwrap();
        assert_ne!(own, "source");
        for flag in [
            "--permission-mode",
            "--permission-prompt-tool",
            "--allowedTools",
        ] {
            assert_eq!(after(&copy.args, flag), after(&plain.args, flag), "{flag}");
        }
        let env = |name: &str| {
            copy.env
                .iter()
                .find(|(n, _)| n == name)
                .map(|(_, v)| v.as_str())
        };
        assert_eq!(env("FORCE_PROMPT_CACHING_5M"), Some("1"));
        assert_eq!(env("CLAUDE_CODE_AUTO_COMPACT_WINDOW"), Some("200000"));
        // Once it has its own conversation, a restart goes on with that one.
        let again = driver.launch(&ctx(Some("mine"), mode));
        assert_eq!(after(&again.args, "--resume"), Some("mine"));
        assert!(!again.args.contains(&"--fork-session".to_string()));
    }
}

#[test]
fn a_codex_copy_gets_the_rights_of_its_own_thread() {
    for mode in [
        RuntimeAccessMode::ApprovalRequired,
        RuntimeAccessMode::FullAccess,
    ] {
        let plain = opened(&mut CodexDriver::default(), &ctx(None, mode));
        assert_eq!(plain["method"], "thread/start");
        let mut driver = CodexDriver::default();
        driver.tune(&copy_of("source"));
        let copy = opened(&mut driver, &ctx(None, mode));
        assert_eq!(copy["method"], "thread/fork");
        assert_eq!(copy["params"]["threadId"], "source");
        for own in ["cwd", "approvalPolicy", "sandbox"] {
            assert!(!plain["params"][own].is_null(), "{own}");
            assert_eq!(copy["params"][own], plain["params"][own], "{own}");
        }
        assert_eq!(
            copy["params"]["config"]["model_auto_compact_token_limit"],
            200_000
        );
        let mut resumed = CodexDriver::default();
        resumed.tune(&copy_of("source"));
        let again = opened(&mut resumed, &ctx(Some("mine"), mode));
        assert_eq!(
            (&again["method"], &again["params"]["threadId"]),
            (&json!("thread/resume"), &json!("mine"))
        );
    }
}

#[test]
fn nothing_asked_for_launches_as_before() {
    let ctx = ctx(None, RuntimeAccessMode::ApprovalRequired);
    let mut driver = ClaudeDriver::new();
    driver.tune(&Tuning::default());
    let spec = driver.launch(&ctx);
    for name in [
        "FORCE_PROMPT_CACHING_5M",
        "ENABLE_PROMPT_CACHING_1H",
        "CLAUDE_CODE_AUTO_COMPACT_WINDOW",
    ] {
        assert!(spec.env.iter().all(|(n, _)| n != name), "{name}");
    }
    let mut codex = CodexDriver::default();
    codex.tune(&Tuning::default());
    assert!(opened(&mut codex, &ctx)["params"].get("config").is_none());
}

#[test]
fn only_drivers_with_a_real_copy_offer_one() {
    assert!(ClaudeDriver::new().forks() && CodexDriver::default().forks());
    for driver in [
        Box::new(AcpDriver::agy("agy")) as Box<dyn StructuredDriver>,
        Box::new(AcpDriver::grok()),
        Box::new(AcpDriver::opencode()),
        Box::new(PiDriver::with_program("pi")),
    ] {
        assert!(!driver.forks());
    }
}

/// The user message Claude gets for `req` under `tuning`.
fn said(tuning: &Tuning, req: &RuntimePromptReq) -> Value {
    let ctx = ctx(None, RuntimeAccessMode::ApprovalRequired);
    let mut driver = ClaudeDriver::new();
    driver.tune(tuning);
    driver.launch(&ctx);
    let ok = |id: &Value| {
        json!({"type":"control_response","response":{"subtype":"success","request_id":id,"response":{}}}).to_string()
    };
    let init = parse(&driver.start(&ctx), 0);
    let ready = driver.on_line(&ok(&init["request_id"]));
    assert!(matches!(ready.events[0], DriverEvent::Ready { .. }));
    let mut step = driver.prompt("t", req).unwrap();
    for _ in 0..5 {
        let line = parse(&step, 0);
        if line["type"] == "user" {
            return line["message"]["content"].clone();
        }
        step = driver.on_line(&ok(&line["request_id"]));
    }
    panic!("no user message");
}

#[test]
fn the_common_start_is_one_marked_block_that_lives_as_long_as_the_clis_own() {
    let text = "rules ä and task";
    let mut req = RuntimePromptReq::of(text);
    req.shared_len = "rules ä".len();
    for (life, ttl) in [(CacheLifetime::Short, "5m"), (CacheLifetime::Long, "1h")] {
        let tuning = Tuning {
            cache: Some(life),
            ..Tuning::default()
        };
        let content = said(&tuning, &req);
        assert_eq!(content[0]["text"], "rules ä");
        assert_eq!(
            content[0]["cache_control"],
            json!({"type": "ephemeral", "ttl": ttl})
        );
        assert_eq!(content[1], json!({"type": "text", "text": " and task"}));
    }
    let plain = json!([{"type": "text", "text": text}]);
    assert_eq!(
        said(&Tuning::default(), &req),
        plain,
        "the CLI's lifetime is unknown"
    );
    let short = Tuning {
        cache: Some(CacheLifetime::Short),
        ..Tuning::default()
    };
    // No common part, all of it, inside a character, past the end.
    for shared_len in [0, text.len(), "rules ".len() + 1, 999] {
        req.shared_len = shared_len;
        assert_eq!(said(&short, &req), plain, "{shared_len}");
    }
}
