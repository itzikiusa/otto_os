//! Code Mode over the actual session catalog. Preserve native identity,
//! reviewer and gateway dispatch. Apply control-plane switches to twins too.
use super::*;
use otto_mcp::{
    code_mode::{native, unpack, Host},
    profiles::canonical,
};

fn twin_for(name: &str) -> Option<&'static Value> {
    let bare = GOVERNED_ALIASED_BY_NATIVE
        .iter()
        .find(|(_, alias)| *alias == name)
        .map_or_else(|| canonical(name), |(key, _)| *key);
    GOVERNED_SPECS
        .iter()
        .find(|s| s["name"].as_str().map(canonical) == Some(bare))
}

impl Host for Ctx {
    async fn catalog(&self) -> Result<Vec<Value>, String> {
        let reviewer = is_vault_docs_reviewer(self.source.as_deref());
        let info = if reviewer {
            None
        } else {
            Some(
                self.enabled_info(true)
                    .await
                    .ok_or("Cannot verify tool access")?,
            )
        };
        let mut listing = handle_v1(self, json!({"id":1,"method":"tools/list"}))
            .await
            .ok_or("Cannot list tools")?;
        let Value::Array(mut tools) = listing["result"]["tools"].take() else {
            return Err("Missing catalog".into());
        };
        if let Some(info) = info {
            if self.profiles.is_some() && info.filter.is_none() {
                return Err("Cannot resolve session profile".into());
            }
            tools.retain_mut(|t| {
                let Some(name) = t["name"].as_str() else {
                    return false;
                };
                if name == UI_REQUEST_CONTROL_TOOL {
                    // The stub invokes ui_state. Do not offer it if this
                    // profile cannot use the underlying command. Code Mode's
                    // tools/list stays fixed even when the grant changes.
                    t["description"] = json!("Ask the owner to allow UI control for this session. Call this alone, then use otto_search again for the visible controls after Allow. Respect Deny and Stop.");
                    return !info.ui_granted
                        && info.names.iter().any(|n| n == "otto.ui_state")
                        && info.filter.as_ref().is_none_or(|f| f.allows("otto.ui_state"));
                }
                let Some(spec) = twin_for(name) else {
                    return name.starts_with("mcp__")
                        || (native::TOOLS.iter().any(|(k, ..)| *k == name)
                            && info.names.iter().any(|n| n == name));
                };
                let full = spec["name"].as_str().unwrap_or_default();
                (!is_ui_spec_name(full) || info.ui_granted)
                    && info.names.iter().any(|n| n == full)
                    && info.filter.as_ref().is_none_or(|f| f.allows(full))
            });
            if !is_narrow_source(self.source.as_deref()) {
                for name in info.names.iter().filter(|s| s.starts_with("otto.rest_")) {
                    if info.filter.as_ref().is_none_or(|f| f.allows(name)) {
                        if let Some(spec) =
                            otto_server::mcp_outward::rest::REST.spec(canonical(name))
                        {
                            tools.push(spec);
                        }
                    }
                }
            }
        }
        Ok(tools)
    }

    async fn invoke(&self, name: &str, args: Value) -> Result<Value, Value> {
        let fail = |why: String| json!({"error":why});
        if !self
            .catalog()
            .await
            .map_err(fail)?
            .iter()
            .any(|s| s["name"] == name)
        {
            return Err(fail(format!("{name} is no longer enabled")));
        }
        if name.starts_with("mcp__") {
            let (env, failed) = gateway_call(self, name, &args).await.map_err(fail)?;
            return if failed || env["executed"] != true {
                Err(env)
            } else {
                Ok(env["content"].clone())
            };
        }
        // Only the bridge knows how to execute these native operations.
        // Bind the approval to the exact input and session. The normal v1
        // handler below still enforces profile, validation, RBAC and audit.
        if native::approval(name).is_some() {
            let body = json!({"tool":name,"profile":self.profiles,"wait_seconds":GOVERNED_WAIT_SECS,
                "arguments":{"session":self.session_id,"workspace":self.workspace_id,"input":args}});
            let env = self
                .post_json_within(
                    "/mcp/otto-tools/invoke?mode=code",
                    &body,
                    Duration::from_secs(GOVERNED_WAIT_SECS + 15),
                )
                .await
                .map_err(fail)?;
            if unpack(env)?["authorized"] != name {
                return Err(fail("Missing approval for native operation".into()));
            }
        }
        // A native writer with a control-plane twin must not miss an approval
        // by being invoked under its session spelling.
        if !is_vault_docs_reviewer(self.source.as_deref()) {
            let write = twin_for(name).filter(|s| s["mutating"] == true);
            if name.starts_with("otto.rest_") || write.is_some() {
                let (full, arguments) = match write {
                    Some(spec) => (
                        spec["name"].as_str().unwrap_or_default(),
                        governed_invoke_args(self, spec, &args),
                    ),
                    None => (name, args),
                };
                let body = json!({"tool":full,"arguments":arguments,"profile":self.profiles,"wait_seconds":GOVERNED_WAIT_SECS});
                let env = self
                    .post_json_within(
                        "/mcp/otto-tools/invoke?mode=code",
                        &body,
                        Duration::from_secs(GOVERNED_WAIT_SECS)
                            + otto_core::mcp_budgets::GOVERNED_RUN_BUDGET,
                    )
                    .await
                    .map_err(fail)?;
                return unpack(env);
            }
        }
        let reply = handle_v1(
            self,
            json!({"id":1,"method":"tools/call","params":{"name":name,"arguments":args}}),
        )
        .await
        .ok_or_else(|| fail("No response".into()))?;
        let result = &reply["result"];
        let data: Value =
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap_or_default())
                .map_err(|_| fail("Invalid tool response".into()))?;
        if result["isError"] != false {
            return Err(data);
        }
        if data.get("executed").is_some() && data.get("decision").is_some() {
            return unpack(data);
        }
        Ok(data)
    }
}

#[test]
fn code_mode_accounts_for_every_native_tool() {
    let mut expected = native_tool_names();
    expected.retain(|n| twin_for(n).is_none());
    expected.sort();
    let mut actual = native::TOOLS
        .iter()
        .map(|(key, ..)| key.to_string())
        .collect::<Vec<_>>();
    actual.sort();
    assert_eq!(actual, expected);
}
