//! The `agent_prompt` workflow node, moved verbatim out of
//! `execute_node`'s match (see `nodes/mod.rs`).

use super::super::*;
use super::NodeCall;

pub(in crate::workflow_engine) async fn execute(
    call: NodeCall<'_>,
    lookup: &otto_workflows::bindings::Lookup<'_>,
) -> Result<(Value, Vec<String>)> {
    // Resolve before hashing dependencies or opening a thread. A missing
    // reference cannot accidentally reuse a reply for another record.
    let prompt = otto_workflows::bindings::prompt(
        call.node
            .params
            .get("prompt")
            .and_then(Value::as_str)
            .unwrap_or(""),
        &call.env.run_input,
        lookup,
    )?;
    let context_instructions = prepend_skills(call.ctx, &call.node.params, &prompt);
    let (context_key, cached) = otto_workflows::review_context::recover(
        &call.ctx.pool,
        &otto_workflows::review_context::ContextInput {
            run_id: &call.env.run_id,
            node_id: &call.node.id,
            params: &call.node.params,
            upstream: &call.input,
            files: &call.env.files,
            default_provider: &call.env.default_provider,
            instructions: &context_instructions,
            previous_run_id: call
                .env
                .run_input
                .get(otto_workflows::rereview::PREVIOUS_RUN_KEY)
                .and_then(Value::as_str),
        },
    )
    .await;
    let NodeCall {
        ctx,
        ws,
        user,
        node,
        input,
        env,
        scope,
        session_tx,
        log_tx,
        activity_tx,
        ..
    } = call;
    let run_cwd: &str = env.run_cwd.as_str();
    let p = &node.params;
    if prompt.trim().is_empty() {
        return Err(otto_core::Error::Invalid("agent node: empty prompt".into()));
    }
    // Run as a real, openable session (reusing the shared session runner)
    // so the run view can watch/inspect it — not the headless PTY.
    let provider = p
        .get("provider")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(env.default_provider.as_str());
    let model = p.get("model").and_then(Value::as_str);
    // File-based handoff (design 2026-07-02): point the agent at the
    // run's context dir (instruction, repos.json, prior step files)
    // and name the step file IT must write. The inline [input data]
    // excerpt stays as a glance — the files are the complete channel.
    let preamble = env.files.preamble_for(
        scope.step_no,
        node_display_name(node),
        scope.iter,
        scope.inner_idx,
    );
    // Inject any per-step skills (`skill`/`skills`) ahead of the prompt so
    // the step runs a specific method "via prompt".
    let full = prepend_skills(
        ctx,
        p,
        &format!(
            "{preamble}{prompt}\n\n[input data]\n{}",
            truncate(&input.to_string(), 4000)
        ),
    );
    let acwd = node_cwd(node, &input, run_cwd);
    let done = env
        .files
        .step_md_path(&crate::workflow_context::step_base_name(
            scope.step_no,
            node_display_name(node),
            scope.iter,
            scope.inner_idx,
        ));
    let (reply, sid, reused) = if let Some(reply) = cached {
        (reply, None, true)
    } else {
        let steering = env
            .files
            .dir_str()
            .and_then(|dir| otto_workflows::steering::claim(std::path::Path::new(&dir)));
        let full = match &steering {
            Some(queued) => format!("{full}{}", queued.section()),
            None => full,
        };
        let (reply, sid) = otto_core::heap(|| {
            run_node_agent(
                ctx,
                ws,
                user,
                node,
                &env.wf_name,
                &env.run_id,
                provider,
                model,
                &full,
                &acwd,
                done,
                session_tx,
                log_tx,
                activity_tx,
            )
        })
        .await?;
        if let Some(queued) = steering {
            match queued.acknowledge() {
                Ok(entries) => {
                    for entry in entries {
                        let _ = session_tx.send(AgentAssociation::Step(
                            otto_workflows::step_util::StepNote::Human(entry),
                        ));
                    }
                }
                Err(e) => {
                    tracing::warn!(run_id = %env.run_id, "could not acknowledge steering notes: {e}")
                }
            }
        }
        (reply, Some(sid), false)
    };
    // Publish WHERE the implementer worked (+ thread the ambient repo/base)
    // so a downstream review/PR is aware of exactly this directory — even
    // when the agent ran in its own per-node cwd. This is what carries the
    // reference from the implementer to the reviewer and the PR.
    let mut out = serde_json::Map::new();
    out.insert("reply".into(), json!(reply));
    if let Some(sid) = sid {
        let key = super::super::step_thread::id_key(ctx, &env.run_id, provider).await;
        out.insert(key.into(), json!(sid));
    }
    if reused {
        out.insert("context_reused".into(), json!(true));
    }
    otto_workflows::review_context::attach(&mut out, context_key);
    out.insert("working_directory".into(), json!(acwd));
    // `repos`/`worktree` forward too so data-flow inspection still
    // shows them — though the run-level registry (RunEnv.files), not
    // input threading, is what downstream git steps rely on.
    for k in ["repo_id", "base", "repos", "worktree", "pr", "pr_branch"] {
        if let Some(v) = input.get(k) {
            if !v.is_null() {
                out.insert(k.into(), v.clone());
            }
        }
    }
    Ok((
        Value::Object(out),
        vec![if reused {
            "context reused: declared dependencies unchanged".into()
        } else {
            "agent turn complete".into()
        }],
    ))
}
