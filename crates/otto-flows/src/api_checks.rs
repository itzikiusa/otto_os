//! A Thread Flow `api` check's requests, run by the daemon through Otto's API
//! client when the run's own worker thread asks (`otto.run_flow_api_check`):
//! the run is recorded on the flow, and only that record can pass the check.

use chrono::Utc;
use otto_core::{Error, Id, Result, api::ApiAutomationRun, domain::User};

use crate::api::FlowsCtx;
use crate::service::{FlowsService, checkpoint};
use crate::types::*;

/// The checkpoint holding check `cid`'s latest API client run.
pub(crate) fn api_run_key(cid: &str) -> String {
    format!("api-run:{cid}")
}

/// The checkpoint holding the port the daemon chose for check `cid`'s
/// service in its latest verifier turn.
pub(crate) fn api_port_key(cid: &str) -> String {
    format!("api-port:{cid}")
}

/// `base_url`'s explicit port.
fn port_of(base_url: &str) -> Option<u16> {
    let rest = base_url.split_once("://")?.1;
    let authority = rest.split(['/', '?', '#']).next()?;
    authority.rsplit_once(':')?.1.parse().ok()
}

/// `http(s)://127.0.0.1|localhost|[::1][:port][/…]`, with no userinfo.
pub(crate) fn is_loopback(base_url: &str) -> bool {
    let Some(rest) = base_url
        .strip_prefix("http://")
        .or_else(|| base_url.strip_prefix("https://"))
    else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().map(|h| format!("[{h}]")),
        None => authority.split(':').next().map(str::to_string),
    };
    !authority.contains('@') && matches!(host.as_deref(), Some("127.0.0.1" | "localhost" | "[::1]"))
}

/// A planned url keeps `{{base_url}}`'s scheme, host and port: what follows
/// the placeholder starts the path, query or fragment. `{{base_url}}@host/`
/// (userinfo), `{{base_url}}.host` or `{{base_url}}{{var}}` re-aimed the
/// request past the loopback port the daemon chose.
pub(crate) fn on_base_url(url: &str) -> bool {
    url.trim_start()
        .strip_prefix("{{base_url}}")
        .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '?', '#']))
}

impl FlowsService {
    /// Run check `cid`'s requests against `base_url` for `session`, a worker
    /// thread of the check's own run, and record the run on the flow.
    pub(crate) async fn run_api_check(
        &self,
        ctx: &dyn FlowsCtx,
        user: &User,
        session: Option<&Id>,
        cid: &str,
        base_url: &str,
    ) -> Result<ApiCheckRun> {
        let refused = || {
            Error::Forbidden(
                "only a worker thread of the check's own flow runs its API check".into(),
            )
        };
        let session = session.ok_or_else(refused)?;
        let run_id = self.store.run_for_check(cid).await?;
        let snap = self.store.snapshot(&run_id).await?;
        let worker = snap
            .agents
            .iter()
            .any(|a| a.session_id.as_ref() == Some(session))
            || self.executor.flow_run_of(session).await.as_ref() == Some(&run_id);
        if !worker {
            return Err(refused());
        }
        let check = snap
            .checks
            .iter()
            .find(|c| c.id == cid)
            .ok_or_else(|| Error::NotFound("flow check".into()))?;
        if check.requests.is_empty() {
            return Err(Error::Invalid("this check has no requests to run".into()));
        }
        // Rows stored before the rule are checked where they are sent.
        if !check.requests.iter().all(|r| on_base_url(&r.url)) {
            return Err(Error::Invalid(
                "each request url must continue {{base_url}} with a path, query or fragment".into(),
            ));
        }
        if !is_loopback(base_url) {
            return Err(Error::Invalid(
                "base_url must be this Mac's loopback, such as http://127.0.0.1:8080: start the \
                 service in your working copy and pass the address it listens on"
                    .into(),
            ));
        }
        let port = self.store.checkpoint(&run_id, &api_port_key(cid)).await?;
        let port = port.and_then(|v| v.as_u64());
        match port {
            None => {
                return Err(Error::Conflict(
                    "this check has no verification turn yet: only its verifier runs it".into(),
                ));
            }
            Some(port) if port_of(base_url).map(u64::from) != Some(port) => {
                return Err(Error::Invalid(format!(
                    "base_url must be http://127.0.0.1:{port}, the port Otto chose for this \
                     check's turn: start the service listening on port {port} and call again"
                )));
            }
            Some(_) => {}
        }
        // The check's own automation, never one found by name; the
        // collection is named per run, so two runs never share request rows.
        let earlier = self.store.checkpoint(&run_id, &api_run_key(cid)).await?;
        let earlier = earlier.and_then(|v| serde_json::from_value::<ApiCheckRun>(v).ok());
        let short = &run_id[run_id.ceil_char_boundary(run_id.len().saturating_sub(6))..];
        let run = ctx
            .run_api_check(
                user,
                &snap.run.workspace_id,
                &run_id,
                &format!("Flow · {} · {short}", snap.run.title),
                &format!("{}. {}", check.seq, check.title),
                earlier.as_ref().map(|e| &e.automation_id),
                &check.requests,
                base_url,
            )
            .await?;
        let record = record(check, &run, base_url, session);
        self.store
            .change(&run_id, |_, out| {
                checkpoint(out, &api_run_key(cid), &record);
                Ok(())
            })
            .await?;
        Ok(record)
    }
}

/// The flow's record of `run`, the API client's stored run of `check`.
pub(crate) fn record(
    check: &ThreadFlowCheck,
    run: &ApiAutomationRun,
    base_url: &str,
    session: &Id,
) -> ApiCheckRun {
    let base = base_url.trim_end_matches('/');
    let steps: Vec<ApiCheckStep> = run
        .report
        .steps
        .iter()
        .zip(&check.requests)
        .map(|(step, planned)| ApiCheckStep {
            name: planned.name.clone(),
            method: planned.method.to_uppercase(),
            url: planned.url.replace("{{base_url}}", base),
            status: step.status,
            duration_ms: step.duration_ms,
            ok: step.ok,
            assertions: step.assertions.clone(),
            response_excerpt: step.response_excerpt.clone(),
            error: step.error.clone(),
        })
        .collect();
    ApiCheckRun {
        automation_id: run.automation_id.clone(),
        run_id: run.id.clone(),
        passed: run.status == "passed"
            && steps.len() == check.requests.len()
            && steps.iter().all(|s| s.ok),
        steps,
        session_id: session.clone(),
        at: Utc::now(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_loopback_base_urls_are_accepted() {
        for ok in [
            "http://127.0.0.1:8080",
            "http://localhost:3000/api",
            "https://[::1]:8443/",
        ] {
            assert!(is_loopback(ok), "{ok}");
        }
        assert_eq!(port_of("http://127.0.0.1:8080/x"), Some(8080));
        assert_eq!(port_of("https://[::1]:8443"), Some(8443));
        assert_eq!(port_of("http://[::1]/"), None);
        assert_eq!(port_of("http://localhost"), None);
        for refused in [
            "http://10.0.0.5:8080",
            "http://example.com",
            "http://127.0.0.1@evil.test/",
            "http://localhost.evil.test",
            "ftp://127.0.0.1",
            "127.0.0.1:8080",
        ] {
            assert!(!is_loopback(refused), "{refused}");
        }
    }
}
