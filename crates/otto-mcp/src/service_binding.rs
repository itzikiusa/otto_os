//! One registered MCP action, as previewed or approved. The alias identifies
//! related requests for display. Authority always requires the entire binding.
use super::*;

pub(super) struct CallBinding {
    pub(super) action: String,
    pub(super) exact: String,
    pub(super) destination: String,
}

pub(super) fn contract(tool: &McpTool) -> String {
    canonical_hash(&json!([
        tool.name,
        tool.description,
        tool.input_schema,
        tool.annotations,
        tool.risk_label,
        tool.injection_risk,
        tool.mutating
    ]))
}

pub(super) fn endpoint(server: &McpServerDetail) -> String {
    canonical_hash(&json!([
        server.id,
        server.workspace_id,
        server.name,
        server.updated_at,
        client_plaintext_hash(server)
    ]))
}

impl CallBinding {
    pub(super) fn new(
        server: &McpServerDetail,
        tool: &McpTool,
        ctx: &InvokeCtx,
        args: &Value,
    ) -> Self {
        let action = canonical_hash(&json!([
            "registered-action-v2",
            ctx.workspace_id,
            ctx.caller_user_id,
            ctx.caller_session_id,
            ctx.caller_kind,
            ctx.direction,
            server.name,
            tool.name,
            canonical_hash(args)
        ]));
        let target = endpoint(server);
        let exact = format!(
            "v2:{action}:{}",
            canonical_hash(&json!([target, contract(tool)]))
        );
        // Cards and previews can be read without Configure. Match the
        // server view's redaction, including the host. The server id and
        // routing revision distinguish destinations under the same alias.
        let origin = if server.transport == "stdio" {
            "Local stdio"
        } else {
            "Remote MCP"
        };
        let destination = format!("{origin} · {} · {}", server.id, &target[..12]);
        Self {
            action,
            exact,
            destination,
        }
    }

    pub(super) fn describe(&self, previous: Option<&str>) -> String {
        let mut label = format!("Destination · {}", self.destination);
        if let Some(old) = previous.filter(|old| *old != self.destination) {
            label.push_str(&format!("\nPrevious destination · {old}"));
        }
        label
    }

    /// Even after a restart the replacement approval can show the old
    /// resolved destination. This lookup is display-only. The scoped prefix
    /// includes the exact arguments, requesting principal, session and alias.
    pub(super) async fn approval_label(&self, svc: &McpService, ctx: &InvokeCtx) -> Result<String> {
        let prior: Option<String> = sqlx::query_scalar(
            "SELECT detail FROM mcp_approvals
             WHERE kind='tool_call' AND workspace_id IS ? AND requested_by IS ?
               AND requested_by_session_id IS ? AND args_hash GLOB ?
               AND detail LIKE 'Destination · %' AND status IN ('pending','approved')
               AND consumed_at IS NULL AND expires_at > ?
             ORDER BY created_at DESC, rowid DESC LIMIT 1",
        )
        .bind(&ctx.workspace_id)
        .bind(&ctx.caller_user_id)
        .bind(&ctx.caller_session_id)
        .bind(format!("v2:{}:*", self.action))
        .bind(chrono::Utc::now().to_rfc3339())
        .fetch_optional(&svc.pool)
        .await
        .map_err(|e| Error::Internal(format!("previous MCP destination: {e}")))?;
        Ok(self.describe(
            prior
                .as_deref()
                .and_then(|text| text.lines().next())
                .and_then(|line| line.strip_prefix("Destination · ")),
        ))
    }
}

pub(super) struct Preview {
    at: Instant,
    exact: String,
    destination: String,
}

impl Preview {
    fn live(&self) -> bool {
        self.at.elapsed() < Duration::from_secs(APPROVAL_TTL_MINS as u64 * 60)
    }
}

impl McpService {
    pub(super) fn record_preview(&self, call: &CallBinding) -> String {
        let Ok(mut previews) = self.previews.lock() else {
            return call.describe(None);
        };
        previews.retain(|_, p| p.live());
        let previous = previews.insert(
            call.action.clone(),
            Preview {
                at: Instant::now(),
                exact: call.exact.clone(),
                destination: call.destination.clone(),
            },
        );
        call.describe(previous.as_ref().map(|p| p.destination.as_str()))
    }

    /// An optional dry run also deserves a fresh look if routing changed.
    /// The runner will still evaluate deny policies before showing anything.
    pub(super) fn preview_changed(&self, call: &CallBinding) -> bool {
        let Ok(previews) = self.previews.lock() else {
            return true;
        };
        previews
            .get(&call.action)
            .is_some_and(|p| p.live() && p.exact != call.exact)
    }

    pub(super) fn take_preview(&self, call: &CallBinding, consume: bool) -> bool {
        let Ok(mut previews) = self.previews.lock() else {
            return false;
        };
        let Some(preview) = previews.get(&call.action) else {
            return false;
        };
        let matches = preview.live() && preview.exact == call.exact;
        if consume && matches {
            previews.remove(&call.action);
        }
        matches
    }
}
