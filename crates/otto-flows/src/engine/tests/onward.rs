//! The blueprint goes on where its plan was made, and what it and its builders
//! are told.

use super::*;

#[tokio::test]
async fn a_builder_gets_every_word_of_the_notes_and_is_told_what_to_read_first() {
    let executor = MockFlowExecutor::new(|turn, _| match turn.role {
        AgentRole::Planner => {
            let mut plan = build_review::plan(&["user.txt"]);
            plan["tasks"][0]["notes"] =
                json!(format!("{}LASTWORD", "a known fact. ".repeat(2_000)));
            plan
        }
        _ => json!({"summary": "done", "approved": true}),
    });
    let (svc, _, fs) = setup(executor.clone()).await;
    let repo = fs.path().join("repo");
    fixture_repo(&repo).await;
    let req = request(&repo, build_review::steps(), json!({}));
    let id = svc.start("w".into(), "u".into(), req).await.unwrap().run.id;
    let end = until(&svc, &id, RunStatus::Completed).await;
    assert!(end.tasks[0].context.ends_with("LASTWORD"));
    let calls = executor.calls.lock().unwrap();
    let mut read = 0;
    for turn in calls
        .iter()
        .filter(|t| matches!(t.role, AgentRole::Implementer | AgentRole::TaskReviewer))
    {
        read += 1;
        assert!(turn.prompt.contains("LASTWORD"), "{:?}", turn.role);
        for rule in [
            "Start with the files this task changes and their direct callers",
            "Do not print many whole files at once",
            "Test suites that start containers run one after another",
        ] {
            assert!(turn.prompt.contains(rule), "{:?}: {rule}", turn.role);
        }
    }
    assert_eq!(read, 2);
}

#[test]
fn a_conversation_is_compacted_by_its_role_and_the_window_of_its_model() {
    let limits = |provider: Option<&str>, model: Option<&str>| {
        let who = FlowRoleAssignment {
            provider: provider.map(Into::into),
            model: model.map(Into::into),
            ..FlowRoleAssignment::default()
        };
        let limit = |role| crate::engine::reuse::context_limit(role, &who);
        assert_eq!(limit(AgentRole::Implementer), limit(AgentRole::Fixer));
        for role in [
            AgentRole::Scanner,
            AgentRole::PlanReviewer,
            AgentRole::TaskReviewer,
            AgentRole::Conductor,
        ] {
            assert_eq!(limit(role), limit(AgentRole::Planner), "{role:?}");
        }
        (limit(AgentRole::Planner), limit(AgentRole::Implementer))
    };
    for model in [
        "claude-opus-5-6",
        "claude-opus-4-6",
        "claude-sonnet-5",
        "claude-haiku-5-5-20260901",
        "claude-sonnet-4-5[1m]",
        "opus",
        "Sonnet",
        "opus[1m]",
    ] {
        let wide = limits(Some("claude"), Some(model));
        assert_eq!(wide, (600_000, 400_000), "{model}");
        assert_eq!(limits(None, Some(model)), wide, "{model}");
    }
    for (provider, model) in [
        ("claude", Some("claude-opus-4-20250514")),
        ("claude", Some("claude-sonnet-4-5-20250929")),
        ("claude", Some("claude-haiku-4-5")),
        ("claude", Some("claude-3-5-sonnet-20241022")),
        ("claude", Some("something-else")),
        ("claude", None),
        ("codex", Some("a-model")),
        ("codex", Some("opus")),
    ] {
        let narrow = limits(Some(provider), model);
        assert_eq!(narrow, (200_000, 250_000), "{provider} {model:?}");
    }
}
