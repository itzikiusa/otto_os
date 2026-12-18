//! Codex queues a server reload. Reading the original thread's registration
//! drives that refresh. A threadless read would probe a different helper.

use super::CodexDriver;
use crate::driver::{DriverError, DriverEvent, DriverStep, StructuredDriver};
use otto_core::agent_runtime::{McpServerSource, McpServerState as State, McpServerStatus};
use serde_json::{json, Value};
use tokio::sync::oneshot;

const RELOAD_ERROR: &str = "Codex could not reload MCP settings.";
const VERIFY_ERROR: &str = "Codex could not verify the Otto connection.";
const DISCONNECTED: &str = "Otto is not connected to this Codex thread.";
const TOOLS_ERROR: &str = "Codex could not read the Otto tool list.";

enum Phase {
    Reload,
    Status,
}

pub(super) struct Reload {
    id: u64,
    phase: Phase,
    thread: String,
    result: oneshot::Sender<Result<usize, DriverError>>,
}

impl Reload {
    pub(super) fn pending(&self) -> bool {
        !self.result.is_closed()
    }
}

impl CodexDriver {
    fn idle_mcp_thread(&self) -> Option<&str> {
        self.thread_id.as_deref().filter(|id| {
            !id.trim().is_empty()
                && self.ready
                && self.thread_req.is_none()
                && self.turn_id.is_none()
                && self.turn_req.is_none()
                && self.queued.is_none()
                && self.pending.is_empty()
        })
    }

    pub(super) fn begin_mcp_reload(
        &mut self,
        result: oneshot::Sender<Result<usize, DriverError>>,
    ) -> Result<DriverStep, DriverError> {
        if self.mcp_reload_pending() {
            return Err(DriverError("Otto is already reconnecting.".into()));
        }
        if result.is_closed() {
            return Err(DriverError("The reconnect request expired.".into()));
        }
        let thread = self
            .idle_mcp_thread()
            .ok_or_else(|| DriverError("Reconnect Otto when the Codex thread is idle.".into()))?
            .to_owned();
        // This method takes no params, including no empty params object.
        self.next_id += 1;
        let id = self.next_id;
        let mut step = DriverStep::default();
        step.write(json!({"id": id, "method":"config/mcpServer/reload"}).to_string());
        self.mcp_reload = Some(Reload {
            id,
            phase: Phase::Reload,
            thread,
            result,
        });
        Ok(step)
    }

    pub(super) fn abort_mcp_reload(&mut self) {
        if let Some(reload) = self.mcp_reload.take() {
            let _ = reload.result.send(Err(DriverError(
                "Codex exited while reconnecting Otto.".into(),
            )));
        }
    }

    pub(super) fn handle_mcp_reply(
        &mut self,
        step: &mut DriverStep,
        id: u64,
        result: Option<&Value>,
        failed: bool,
    ) -> bool {
        if self.mcp_reload.as_ref().map(|r| r.id) != Some(id) {
            return false;
        }
        let Some(mut reload) = self.mcp_reload.take() else {
            return false;
        };
        if !reload.pending() {
            return true;
        }
        if self.idle_mcp_thread() != Some(&reload.thread) {
            let _ = reload.result.send(Err(DriverError(
                "The Codex thread changed while reconnecting Otto.".into(),
            )));
            return true;
        }
        let reply = result.filter(|_| !failed);
        let outcome = match reload.phase {
            Phase::Reload if reply.is_some_and(Value::is_object) => {
                let (id, line) = self.request(
                    "mcpServerStatus/list",
                    json!({"threadId": reload.thread, "serverName": "otto", "detail": "full"}),
                );
                reload.id = id;
                reload.phase = Phase::Status;
                self.mcp_reload = Some(reload);
                step.write(line);
                return true;
            }
            Phase::Reload => Err((State::Failed, RELOAD_ERROR)),
            Phase::Status => verify(reply, &reload.thread),
        };
        let (state, reason) = match outcome {
            Ok(_) => (State::Connected, None),
            Err((state, message)) => (state, Some(message.to_owned())),
        };
        if reload
            .result
            .send(outcome.map_err(|(_, message)| DriverError(message.into())))
            .is_ok()
        {
            self.mcp_failures.retain(|(name, _)| name != "otto");
            step.push(DriverEvent::McpServers {
                servers: vec![McpServerStatus {
                    name: "otto".into(),
                    source: McpServerSource::Cli,
                    state,
                    reason,
                }],
                spawn: false,
            });
        }
        true
    }
}

/// A failed connection can still return its last tool map and no toolsError.
/// Only count tools from the exact connected registration.
fn verify(reply: Option<&Value>, thread: &str) -> Result<usize, (State, &'static str)> {
    let invalid = (State::Failed, VERIFY_ERROR);
    let reply = reply.ok_or(invalid)?;
    let [row] = reply["data"].as_array().ok_or(invalid)?.as_slice() else {
        return Err(invalid);
    };
    if row["name"] != "otto"
        || !reply["nextCursor"].is_null()
        || [reply, row]
            .iter()
            .any(|v| v.get("threadId").is_some_and(|id| id != thread))
    {
        return Err(invalid);
    }
    match row["runtimeStatus"].as_str() {
        Some("connected") => {}
        Some("authenticationRequired") => return Err((State::NeedsAuth, DISCONNECTED)),
        Some("disabled") => return Err((State::Disabled, DISCONNECTED)),
        Some("starting") => return Err((State::Starting, DISCONNECTED)),
        _ => return Err((State::Failed, DISCONNECTED)),
    }
    if !row["toolsError"].is_null() {
        return Err((State::Failed, TOOLS_ERROR));
    }
    let tools = row["tools"]
        .as_object()
        .ok_or((State::Failed, TOOLS_ERROR))?;
    Ok(tools.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn idle() -> CodexDriver {
        CodexDriver {
            ready: true,
            thread_id: Some("original".into()),
            ..Default::default()
        }
    }

    fn feed(driver: &mut CodexDriver, line: Value) -> DriverStep {
        driver.on_line_streaming(&line.to_string())
    }

    fn only_write(step: DriverStep) -> Value {
        assert_eq!(step.writes.len(), 1);
        assert!(step.events.is_empty());
        assert!(step.signal.is_none());
        serde_json::from_str(&step.writes[0]).unwrap()
    }

    fn start(driver: &mut CodexDriver) -> oneshot::Receiver<Result<usize, DriverError>> {
        let (tx, rx) = oneshot::channel();
        let id = driver.next_id + 1;
        let line = only_write(driver.reload_mcp(tx).unwrap());
        assert_eq!(line, json!({"id":id,"method":"config/mcpServer/reload"}));
        assert!(driver.mcp_reload_pending());
        rx
    }

    fn acknowledge(driver: &mut CodexDriver) {
        let id = driver.next_id;
        let line = only_write(feed(driver, json!({"id":id,"result":{}})));
        assert_eq!(
            line,
            json!({"id":id+1,"method":"mcpServerStatus/list",
                "params":{"threadId":"original","serverName":"otto","detail":"full"}})
        );
    }

    fn projected(step: &DriverStep) -> &McpServerStatus {
        let [DriverEvent::McpServers {
            servers,
            spawn: false,
        }] = &step.events[..]
        else {
            panic!("expected exactly one server update");
        };
        assert!(step.writes.is_empty() && step.signal.is_none());
        assert_eq!(servers.len(), 1);
        assert_eq!(servers[0].name, "otto");
        &servers[0]
    }

    #[test]
    fn reload_confirms_only_the_named_live_thread_and_never_starts_a_turn() {
        for (tools, count) in [(json!({}), 0), (json!({"private-tool":{},"second":{}}), 2)] {
            let mut d = idle();
            d.mcp_failures.push(("otto".into(), "old failure".into()));
            let mut rx = start(&mut d);
            acknowledge(&mut d);
            for state in ["starting", "failed", "ready"] {
                let step = feed(
                    &mut d,
                    json!({"method":"mcpServer/startupStatus/updated",
                    "params":{"threadId":"original","name":"otto","status":state,"error":"private-error"}}),
                );
                assert_eq!(step, DriverStep::default());
            }
            assert!(rx.try_recv().is_err());
            let step = feed(
                &mut d,
                json!({"id":2,"result":{"data":[{"name":"otto",
                "runtimeStatus":"connected","tools":tools,"toolsError":null}],"nextCursor":null}}),
            );
            assert_eq!(rx.try_recv().unwrap(), Ok(count));
            let status = projected(&step);
            assert_eq!(status.state, State::Connected);
            assert!(status.reason.is_none() && d.mcp_failures.is_empty());
            assert!(!d.mcp_reload_pending() && d.turn_id.is_none());
            assert!(!d.snapshot_state().to_string().contains("private-"));
        }
    }

    #[test]
    fn stale_catalog_failed_verification_and_rpc_errors_never_report_connected() {
        for (response, state, message) in [
            (
                json!({"id":1,"error":{"message":"private-error"}}),
                State::Failed,
                RELOAD_ERROR,
            ),
            (json!({"id":1,"result":false}), State::Failed, RELOAD_ERROR),
            (
                json!({"id":2,"error":{"message":"private-error"}}),
                State::Failed,
                VERIFY_ERROR,
            ),
            (
                json!({"id":2,"result":{"data":[]}}),
                State::Failed,
                VERIFY_ERROR,
            ),
            (
                json!({"id":2,"result":{"data":[{"name":"other","runtimeStatus":"connected","tools":{}}]}}),
                State::Failed,
                VERIFY_ERROR,
            ),
            (
                json!({"id":2,"result":{"threadId":"wrong","data":[{"name":"otto","runtimeStatus":"connected","tools":{}}]}}),
                State::Failed,
                VERIFY_ERROR,
            ),
            (
                json!({"id":2,"result":{"data":[{"name":"otto","runtimeStatus":"failed","tools":{"private-tool":{}},"toolsError":null}]}}),
                State::Failed,
                DISCONNECTED,
            ),
            (
                json!({"id":2,"result":{"data":[{"name":"otto","runtimeStatus":"authenticationRequired"}]}}),
                State::NeedsAuth,
                DISCONNECTED,
            ),
            (
                json!({"id":2,"result":{"data":[{"name":"otto","runtimeStatus":"connected","tools":{},"toolsError":"private-error"}]}}),
                State::Failed,
                TOOLS_ERROR,
            ),
            (
                json!({"id":2,"result":{"data":[{"name":"otto","runtimeStatus":"connected"}]}}),
                State::Failed,
                TOOLS_ERROR,
            ),
        ] {
            let mut d = idle();
            let mut rx = start(&mut d);
            if response["id"] == 2 {
                acknowledge(&mut d);
            }
            let step = feed(&mut d, response);
            let status = projected(&step);
            assert_eq!(status.state, state);
            assert_eq!(status.reason.as_deref(), Some(message));
            assert_eq!(rx.try_recv().unwrap(), Err(DriverError(message.into())));
            assert!(!d.mcp_reload_pending());
        }
    }

    #[test]
    fn closed_receivers_and_stale_replies_cannot_block_or_complete_another_reload() {
        let mut d = idle();
        let (tx, rx) = oneshot::channel();
        drop(rx);
        assert!(d.reload_mcp(tx).is_err());
        let old = start(&mut d);
        let (duplicate, _rx) = oneshot::channel();
        assert!(d.reload_mcp(duplicate).is_err());
        drop(old);
        assert!(!d.mcp_reload_pending());
        assert_eq!(
            feed(&mut d, json!({"id":1,"result":{}})),
            DriverStep::default()
        );
        let stale = start(&mut d);
        acknowledge(&mut d);
        drop(stale);
        let mut latest = start(&mut d);
        assert_eq!(
            feed(
                &mut d,
                json!({"id":3,"result":{"data":[{"name":"otto","runtimeStatus":"connected","tools":{}}]}})
            ),
            DriverStep::default()
        );
        assert!(d.mcp_reload_pending());
        acknowledge(&mut d);
        d.on_exit(None);
        assert!(latest.try_recv().unwrap().is_err());
        assert!(!d.mcp_reload_pending());
        let (after_exit, _rx) = oneshot::channel();
        assert!(d.reload_mcp(after_exit).is_err());
    }

    #[test]
    fn bad_output_expired_status_and_thread_change_never_publish_a_catalog() {
        let mut d = idle();
        let wait = start(&mut d);
        acknowledge(&mut d);
        let malformed = d.on_line(r#"{"id":2,"result":{"data":[{"tools":{"private-tool":"#);
        assert!(matches!(&malformed.events[..], [DriverEvent::Error(error)]
            if !error.message.contains("private-tool")));
        let status = |id| {
            json!({"id":id,"result":{"data":[{"name":"otto",
            "runtimeStatus":"connected","tools":{},"toolsError":null}]}})
        };
        drop(wait);
        assert_eq!(feed(&mut d, status(2)), DriverStep::default());
        let mut wait = start(&mut d);
        acknowledge(&mut d);
        d.thread_id = Some("replacement".into());
        assert_eq!(feed(&mut d, status(4)), DriverStep::default());
        assert!(wait.try_recv().unwrap().is_err());
        assert_eq!(d.thread_id.as_deref(), Some("replacement"));
        assert!(!d.mcp_reload_pending());
    }

    #[test]
    fn no_reload_for_a_busy_or_unready_thread_and_no_replay_after_adoption() {
        let mut d = CodexDriver::default();
        for (ready, thread, turn) in [
            (false, Some("a"), None),
            (true, None, None),
            (true, Some(" "), None),
            (true, Some("a"), Some("turn")),
        ] {
            d.ready = ready;
            d.thread_id = thread.map(String::from);
            d.turn_id = turn.map(String::from);
            let snapshot = d.snapshot_state();
            let (tx, _rx) = oneshot::channel();
            assert!(d.reload_mcp(tx).is_err());
            assert_eq!(snapshot, d.snapshot_state());
        }
        let mut d = idle();
        let mut rx = start(&mut d);
        let snapshot = d.snapshot_state();
        assert!(snapshot.get("mcp_reload").is_none());
        let mut adopted = CodexDriver::default();
        adopted.restore_state(&snapshot).unwrap();
        assert!(!adopted.mcp_reload_pending());
        assert_eq!(
            feed(&mut adopted, json!({"id":1,"result":{}})),
            DriverStep::default()
        );
        // A server request can reuse a client-side numeric RPC id.
        feed(
            &mut d,
            json!({"id":1,"method":"item/fileChange/requestApproval","params":{"threadId":"original"}}),
        );
        assert!(d.mcp_reload_pending());
        let snapshot = d.snapshot_state();
        assert_eq!(
            feed(&mut d, json!({"id":1,"result":{}})),
            DriverStep::default()
        );
        assert!(rx.try_recv().unwrap().is_err());
        assert_eq!(d.pending.len(), 1);
        assert_eq!(snapshot, d.snapshot_state());
    }
}
