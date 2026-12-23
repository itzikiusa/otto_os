//! A statement an agent waits for has no time limit of Otto's. What ends one is its
//! caller, who is gone when the agent or its run was stopped, or a lost
//! connection: that is found by asking the server, never by a clock.

use std::time::Duration;

use otto_core::{Error, Result};

use super::{meta_cache::dead_session, Resolved};
use crate::driver::Probe;
use crate::types::{CancelToken, QueryRequest, QueryResult};

/// New tries for a read whose connection was lost.
const TRIES: u32 = 3;
/// Between them, longer each time.
pub(super) const PAUSE: Duration = Duration::from_secs(if cfg!(test) { 0 } else { 5 });
/// How often the server is asked about a read that still runs.
const PROBE_EVERY: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 30 });

/// `timeout_ms` of a request that must not be cut: absent is each engine's
/// own default.
pub(super) const NO_LIMIT: Option<u64> = Some(0);

pub(super) fn unlimited(req: &QueryRequest) -> bool {
    req.timeout_ms == NO_LIMIT
}

/// Did this read fail because its connection was lost, or could not be opened?
/// Without a limit more counts: a server that restarts refuses for a while.
pub(super) fn unanswered(req: &QueryRequest, result: &Result<QueryResult>) -> bool {
    let Err(error) = result else {
        return false;
    };
    let said = error.to_string();
    dead_session(&said)
        || (unlimited(req) && {
            let said = said.to_ascii_lowercase();
            [
                "connection refused",
                "handshake timed out",
                "server selection timeout",
            ]
            .iter()
            .any(|sign| said.contains(sign))
        })
}

/// How often such a read is repeated.
pub(super) fn tries(req: &QueryRequest) -> u32 {
    match unlimited(req) {
        true => TRIES,
        false => 1,
    }
}

/// What an agent is told about a write whose answer was lost. It is never
/// repeated: it may have been done.
pub(super) fn unsettled(req: &QueryRequest, result: Result<QueryResult>) -> Result<QueryResult> {
    match result {
        Err(e) if unlimited(req) && dead_session(&e.to_string()) => Err(Error::Upstream(format!(
            "the connection was lost while this statement ran, so nobody knows whether it was \
             done; read the data to find out before you run it again: {}",
            e.public_message()
        ))),
        other => other,
    }
}

/// What an agent is told when no new try found the server.
pub(super) fn unreachable(req: &QueryRequest, result: Result<QueryResult>) -> Result<QueryResult> {
    let lost = unlimited(req) && unanswered(req, &result);
    match result {
        Err(e) if lost => Err(Error::Upstream(format!(
            "could not connect to this database, also after {TRIES} new tries; go on without the \
             answer and say that it is unknown: {}",
            e.public_message()
        ))),
        other => other,
    }
}

/// Ends the statement on the server when nobody waits for it any more.
pub(super) struct StopWhenDropped {
    read: Option<(Resolved, CancelToken)>,
}

impl StopWhenDropped {
    pub(super) fn new(r: &Resolved, token: &CancelToken) -> Self {
        Self {
            read: Some((r.clone(), token.clone())),
        }
    }

    pub(super) fn answered(mut self) {
        self.read = None;
    }
}

impl Drop for StopWhenDropped {
    fn drop(&mut self) {
        let Some((r, token)) = self.read.take() else {
            return;
        };
        // Without a handle the statement was never sent.
        let Some(handle) = token.handle() else {
            return;
        };
        let Ok(runtime) = tokio::runtime::Handle::try_current() else {
            return;
        };
        runtime.spawn(async move {
            // Twice: a statement that was just being sent can arrive after the
            // first request to end it.
            for wait in [0, 1] {
                tokio::time::sleep(Duration::from_secs(wait)).await;
                if let Err(error) = r.driver.cancel(&r.config, &handle).await {
                    tracing::warn!(%error, "an agent's stopped query may still run on the server");
                }
            }
        });
    }
}

/// Whether the server lost a read that Otto still waits for: the network
/// between them dropped the connection without a word.
#[derive(Default)]
struct Watch {
    /// The server that was seen running it. Behind a balancer the question can
    /// reach another one, which knows nothing about it.
    server: Option<String>,
    gone: u32,
}

impl Watch {
    fn lost(&mut self, probe: Option<Probe>) -> bool {
        let Some(probe) = probe else {
            return false;
        };
        if probe.running {
            self.server = Some(probe.server);
            self.gone = 0;
        } else if self.server.as_ref() == Some(&probe.server) {
            self.gone += 1;
        }
        // Once can be an answer that is on its way.
        self.gone > 1
    }
}

/// Ends when the connection of a read without a limit is lost, with an error
/// that reads as [`dead_session`]: the read is repeated.
pub(super) async fn lost(r: &Resolved, req: &QueryRequest, token: &CancelToken) -> Error {
    if !unlimited(req) {
        return std::future::pending().await;
    }
    let mut watch = Watch::default();
    loop {
        tokio::time::sleep(PROBE_EVERY).await;
        let probe = match token.handle() {
            Some(handle) => r.driver.probe(&r.config, &handle).await,
            None => None,
        };
        if watch.lost(probe) {
            break;
        }
    }
    crate::types::upstream(
        "error communicating with database: the server no longer runs this query and no answer \
         came; the connection was lost",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_is_lost_only_when_the_server_that_ran_it_says_so_twice() {
        let from = |server: &str, running| {
            Some(Probe {
                server: server.into(),
                running,
            })
        };
        let mut watch = Watch::default();
        // Never seen: another server behind a balancer, or no right to look.
        for probe in [None, from("b", false), from("b", false), from("b", false)] {
            assert!(!watch.lost(probe));
        }
        assert!(!watch.lost(from("a", true)));
        assert!(!watch.lost(from("b", false)));
        assert!(!watch.lost(from("b", false)));
        assert!(!watch.lost(from("a", false)));
        assert!(!watch.lost(from("a", true)), "it runs after all");
        assert!(!watch.lost(from("a", false)));
        assert!(watch.lost(from("a", false)));
    }
}
