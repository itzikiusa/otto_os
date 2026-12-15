//! A workflow edit is prepared from the stored graph. Never let the caller
//! supply the replacement graph, old values, or the contents of the card.
use super::*;
use crate::feature_guard::HasGrants as _;
use otto_core::domain::{Capability, Feature, User};
use otto_core::workflows::WorkflowGraph;

pub(super) struct Prepared {
    preview: Value,
    graph: WorkflowGraph,
    pub save: bool,
}

impl Prepared {
    pub fn detail(&self) -> String {
        format!(
            "Save these workflow changes? No run will start. {}",
            self.preview
        )
    }

    pub async fn execute(
        self,
        ctx: &ServerCtx,
        user: &User,
        decision: governance::Decision,
    ) -> Result<Value, Error> {
        if !self.save {
            return Ok(self.preview);
        }
        if !matches!(
            decision,
            governance::Decision::Approved | governance::Decision::AutoApproved
        ) {
            return Err(Error::Forbidden("Workflow edit requires approval".into()));
        }
        // PATCH repeats authentication, graph checks and the atomic version check.
        let lease = crate::self_call::lease(
            &ctx.pool,
            &ctx.base_url,
            &user.id,
            crate::self_call::LABEL_EXEC,
            None,
        )
        .await?;
        let id = self.preview["workflow_id"].as_str().unwrap_or_default();
        let url = format!(
            "{}/api/v1/workflows/{}",
            ctx.base_url.trim_end_matches('/'),
            seg(id)
        );
        let body = json!({"expected_version":self.preview["expected_version"],"graph":self.graph});
        let saved = self_patch(crate::self_call::client(), lease.token(), &url, &body).await?;
        Ok(
            json!({"workflow_id":id,"version":saved["version"],"changes":self.preview["changes"],"saved":true}),
        )
    }
}

pub(super) async fn prepare(ctx: &ServerCtx, user: &User, args: &Value) -> Result<Prepared, Error> {
    let invalid = |msg: &str| Error::Invalid(msg.into());
    let id = args["workflow_id"]
        .as_str()
        .ok_or_else(|| invalid("workflow_id required"))?;
    let version = args["expected_version"]
        .as_i64()
        .ok_or_else(|| invalid("expected_version required"))?;
    let wf = otto_state::WorkflowsRepo::new(ctx.pool.clone())
        .get(&id.to_owned())
        .await?;
    if args["workspace_id"] != wf.workspace_id
        || ctx.grants().capability_of(user, Feature::Workflows).await? < Capability::Edit
    {
        return Err(Error::Forbidden("workflow edit access required".into()));
    }
    ctx.roles
        .check(user, &wf.workspace_id, WorkspaceRole::Editor)
        .await?;
    if version != wf.version {
        return Err(Error::Conflict(format!(
            "Workflow is now version {}. Request a fresh preview.",
            wf.version
        )));
    }
    let (graph, changes) = otto_workflows::prompt_edit::apply(wf.graph, &args["edits"])?;
    crate::workflow_validation::ensure_savable(&graph)?;
    // PATCH upgrades legacy write nodes. Do not silently approve an extra
    // migration while showing only the requested prompt changes.
    let mut upgraded = graph.clone();
    crate::workflow_engine::migrate_db_writes(ctx, &mut upgraded, None).await;
    if json!(upgraded) != json!(graph) {
        return Err(invalid(
            "Save the legacy workflow in the editor before editing prompts",
        ));
    }
    let mut preview = json!({"workflow_id":wf.id,"name":wf.name,"workspace_id":wf.workspace_id,"expected_version":version,"changes":changes});
    let hash = canonical_hash(&preview);
    let save = args.get("preview_hash").is_some();
    if save && args["preview_hash"] != hash {
        return Err(Error::Conflict(
            "Edit differs from preview. Request a fresh preview.".into(),
        ));
    }
    preview["preview_hash"] = json!(hash);
    Ok(Prepared {
        preview,
        graph,
        save,
    })
}
