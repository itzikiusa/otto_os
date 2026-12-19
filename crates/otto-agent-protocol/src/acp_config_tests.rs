fn options(model: &str, mode: &str, effort: &str) -> Value {
    json!({"sessionId":"s","configOptions":[
        {"id":"model","category":"model","type":"select","currentValue":model,
            "options":[{"value":"one"},{"value":"two"}]},
        {"id":"mode","category":"mode","type":"select","currentValue":mode,
            "options":[{"value":"build"},{"value":"plan"}]},
        {"id":"depth","category":"thought_level","type":"select","currentValue":effort,
            "options":[{"value":"low"},{"value":"high"}]}
    ]})
}

fn open(d: &mut AcpDriver, ctx: &LaunchContext, result: Value) -> DriverStep {
    let init = d.start(ctx);
    let create = ack(d, &init, json!({"protocolVersion":1}));
    ack(d, &create, result)
}

#[test]
fn config_model_and_effort_replies_can_leave_or_enter_plan_mode() {
    for via_model in [true, false] {
        for (before, after, requested) in [
            ("plan", "build", "plan"),
            ("build", "plan", "build"),
            ("build", "plan", "plan"),
            ("plan", "build", "build"),
        ] {
            let mut d = AcpDriver::opencode();
            open(&mut d, &ctx(None), options("one", before, "low"));
            let req = RuntimePromptReq {
                plan: requested == "plan",
                model: via_model.then(|| "two".into()),
                effort: (!via_model).then(|| "high".into()),
                ..RuntimePromptReq::of("review")
            };
            let start = d.prompt("t", &req).unwrap();
            let change = if via_model {
                options("two", after, "low")
            } else {
                options("one", after, "high")
            };
            let mut next = ack(&mut d, &start, change);
            if after != requested {
                assert!(next.dispatch_turn.is_none());
                assert_eq!(sent(&next, 0)["params"]["configId"], "mode");
                assert_eq!(sent(&next, 0)["params"]["value"], requested);
                // A partial ACK confirms the requested mode and preserves
                // the other settings without retrying the whole sequence.
                next = ack(&mut d, &next, json!({}));
            }
            assert_eq!(next.writes.len(), 1);
            assert_eq!(sent(&next, 0)["method"], "session/prompt");
            assert_eq!(d.state.plan_active, req.plan);
        }
    }
}

#[test]
fn config_contradictory_later_acks_stop_before_dispatch_instead_of_looping() {
    for (during, changed) in [
        ("effort", "model"),
        ("mode", "model"),
        ("mode", "reasoning effort"),
    ] {
        let mut d = AcpDriver::opencode();
        open(&mut d, &ctx(None), options("one", "build", "low"));
        let req = RuntimePromptReq {
            plan: true,
            model: Some("two".into()),
            effort: Some("high".into()),
            ..RuntimePromptReq::of("plan only")
        };
        let model = d.prompt("t", &req).unwrap();
        let effort = ack(&mut d, &model, options("two", "build", "low"));
        let rejected = if during == "effort" {
            ack(&mut d, &effort, options("one", "build", "high"))
        } else {
            let mode = ack(&mut d, &effort, options("two", "build", "high"));
            assert_eq!(sent(&mode, 0)["params"]["value"], "plan");
            let response = if changed == "model" {
                options("one", "plan", "high")
            } else {
                options("two", "plan", "low")
            };
            ack(&mut d, &mode, response)
        };
        assert!(rejected.writes.is_empty());
        assert!(rejected.dispatch_turn.is_none());
        assert!(d.pending_dispatch().is_none());
        assert!(rejected.events.iter().any(|event| matches!(event, DriverEvent::Fatal(f)
            if f.class == "configuration_changed" && f.message.contains(changed) && f.retryable == Some(true))));
        if changed == "model" {
            assert_eq!(d.state.model.as_deref(), Some("one"));
        }
    }
}

#[test]
fn config_model_ack_cannot_silently_widen_access() {
    let mut d = AcpDriver::agy("agy");
    let modes = |model: &str, mode: &str| {
        json!({"sessionId":"s","configOptions":[
            {"id":"model","category":"model","currentValue":model},
            {"id":"mode","category":"mode","currentValue":mode,
                "options":[{"value":"default"},{"value":"accept-edits"}]}
        ]})
    };
    open(&mut d, &ctx(None), modes("one", "default"));
    let model = d
        .prompt(
            "t",
            &RuntimePromptReq {
                model: Some("two".into()),
                ..RuntimePromptReq::of("review")
            },
        )
        .unwrap();
    let restore = ack(&mut d, &model, modes("two", "accept-edits"));
    assert!(restore.dispatch_turn.is_none());
    assert_eq!(sent(&restore, 0)["params"]["value"], "default");
    assert_eq!(d.state.access, RuntimeAccessMode::ApprovalRequired);
    let refused = ack(&mut d, &restore, modes("two", "accept-edits"));
    assert!(refused.writes.is_empty());
    assert!(refused
        .events
        .iter()
        .any(|ev| matches!(ev, DriverEvent::Fatal(f) if f.class == "mode_refused")));
}

#[test]
fn config_active_agy_model_uses_explicit_efforts_over_inferred_variants() {
    let mut d = AcpDriver::agy("agy");
    open(
        &mut d,
        &ctx(None),
        json!({"sessionId":"s","models":{
        "currentModelId":"foo", "availableModels":[{"modelId":"foo-low"},{"modelId":"foo-high"}]
    }, "configOptions":[{"id":"thought_level","category":"thought_level","type":"select",
        "currentValue":"high","options":[{"value":"high"}]}]}),
    );
    assert_eq!(d.capabilities().efforts, ["high"]);
    let effort = d
        .prompt(
            "t",
            &RuntimePromptReq {
                effort: Some("high".into()),
                ..RuntimePromptReq::of("review")
            },
        )
        .unwrap();
    assert_eq!(sent(&effort, 0)["params"]["value"], "high");
}
