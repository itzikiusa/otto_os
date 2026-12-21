//! Mutating calls: trigger (with parameters), abort, Replay.
//!
//! All are plain token-authenticated POSTs: API-token requests are exempt
//! from CSRF crumbs (verified live: `POST …/build` with a token and no crumb
//! → 201; the same POST with the password → 403 "No valid crumb").
//! Confirmation, audit and the agent rule are the caller's (the console's
//! routes), not this module's.

use serde::{Deserialize, Serialize};

use crate::client::{job_path, JResult, JenkinsClient, JenkinsError};

/// What a trigger produced: the queue item to watch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Triggered {
    /// `queue/item/<id>` — follow it with [`crate::nodes::queue_item`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue_id: Option<u64>,
}

fn queue_id(location: Option<&str>) -> Option<u64> {
    let loc = location?;
    let rest = &loc[loc.find("/queue/item/")? + "/queue/item/".len()..];
    rest.trim_end_matches('/').parse().ok()
}

/// Start `job`: `buildWithParameters` when `params` is not empty, else
/// `build` — which a parameterized job refuses ("This page expects a form
/// submission"), so then `buildWithParameters` with the defaults. On a
/// multibranch project or organization folder `build` starts a scan ("Scan
/// repository now").
pub async fn trigger(
    c: &JenkinsClient,
    job: &str,
    params: &[(String, String)],
) -> JResult<Triggered> {
    let post = |endpoint: &'static str| {
        c.post_form_owned(format!("{}{endpoint}?delay=0", job_path(job)), params)
    };
    let reply = if params.is_empty() {
        match post("build").await {
            Err(JenkinsError::Upstream(m)) if m.contains("expects a form submission") => {
                post("buildWithParameters").await
            }
            other => other,
        }
    } else {
        post("buildWithParameters").await
    };
    let reply = reply.map_err(|e| match e {
            JenkinsError::Upstream(m) if m.contains("is not parameterized") => JenkinsError::Upstream(format!(
                "{m}. Jenkins learns a Pipeline's parameters on its first run: build it once without parameters."
            )),
            other => other,
    })?;
    Ok(Triggered {
        queue_id: queue_id(reply.header("location")),
    })
}

/// The result of build `number` when it is no longer running (`None`:
/// still running), so an abort of a finished build can say so.
pub async fn finished(c: &JenkinsClient, job: &str, number: u64) -> JResult<Option<String>> {
    let b: serde_json::Value = c
        .get_json(&format!(
            "{}{number}/api/json?tree=building,result",
            job_path(job)
        ))
        .await?;
    Ok((!b["building"].as_bool().unwrap_or(false))
        .then(|| b["result"].as_str().unwrap_or("not built").to_string()))
}

/// Abort a running build (`{build}/stop`).
pub async fn abort(c: &JenkinsClient, job: &str, number: u64) -> JResult<()> {
    c.post_form(&format!("{}{number}/stop", job_path(job)), &[])
        .await?;
    Ok(())
}

/// Outcome of cancelling a queued Jenkins item by queue ID (OT-25.27),
/// explicitly surfacing the race where an executor already started the build
/// before `queue/cancelItem` arrived.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum QueueCancelOutcome {
    /// The queued item was cleanly removed before it started executing.
    Cancelled {
        queue_id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        task: Option<String>,
    },
    /// Race handled: the queued item had already started executing as a build
    /// before cancellation arrived. Callers can navigate to or abort `build_number`.
    AlreadyStarted {
        queue_id: u64,
        task: String,
        build_number: u64,
        abort_available: bool,
        message: String,
    },
    /// The queued item was already cancelled prior to this request.
    AlreadyCancelled {
        queue_id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        task: Option<String>,
    },
    /// Unconfirmed cancellation: the probe still shows the item queued with
    /// `cancelled=false` and no build number yet (OT-25.27).
    StillQueued {
        queue_id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        task: Option<String>,
        message: String,
    },
    /// Cancellation could not be confirmed (e.g. 404 on cancel and unavailable probe).
    PendingRecheck {
        queue_id: u64,
        #[serde(skip_serializing_if = "Option::is_none")]
        task: Option<String>,
        message: String,
    },
}

/// Classify a queue item's post-cancel state after `POST queue/cancelItem`.
pub fn classify_queue_cancel_race(
    queue_id: u64,
    post_succeeded: bool,
    state: Option<&crate::nodes::QueueState>,
) -> QueueCancelOutcome {
    if let Some(st) = state {
        if let Some(build_number) = st.build_number {
            let task = st.item.task.clone();
            let message = format!(
                "Queue item #{queue_id} ({task}) already started as build #{build_number}; abort the running build instead."
            );
            return QueueCancelOutcome::AlreadyStarted {
                queue_id,
                task,
                build_number,
                abort_available: true,
                message,
            };
        }
        let task = (!st.item.task.is_empty()).then(|| st.item.task.clone());
        if st.cancelled {
            return if post_succeeded {
                QueueCancelOutcome::Cancelled { queue_id, task }
            } else {
                QueueCancelOutcome::AlreadyCancelled { queue_id, task }
            };
        }
        // Item is still queued (`cancelled == false` and no `build_number`):
        // NEVER claim Cancelled — report StillQueued so the caller rechecks.
        let who = task
            .as_deref()
            .map(|t| format!(" ({t})"))
            .unwrap_or_default();
        return QueueCancelOutcome::StillQueued {
            queue_id,
            task,
            message: format!(
                "Queue item #{queue_id}{who} still appears queued (cancellation not yet confirmed); recheck queue status."
            ),
        };
    }
    if post_succeeded {
        QueueCancelOutcome::Cancelled {
            queue_id,
            task: None,
        }
    } else {
        QueueCancelOutcome::PendingRecheck {
            queue_id,
            task: None,
            message: format!(
                "Queue item #{queue_id} returned 404 and its status could not be confirmed; recheck queue and recent builds."
            ),
        }
    }
}

/// Cancel a queued Jenkins item by its queue ID (`POST queue/cancelItem?id=<id>`),
/// probing `queue/item/<id>` afterwards (with one bounded recheck if still queued)
/// so the race where an executor already started the build returns
/// [`QueueCancelOutcome::AlreadyStarted`] and an unconfirmed cancel returns
/// [`QueueCancelOutcome::StillQueued`] instead of falsely claiming success (OT-25.27).
pub async fn cancel_queue_item(c: &JenkinsClient, queue_id: u64) -> JResult<QueueCancelOutcome> {
    let post_res = c
        .post_form(&format!("queue/cancelItem?id={queue_id}"), &[])
        .await;
    let post_ok = match post_res {
        Ok(_) | Err(JenkinsError::Redirected(_)) => true,
        // Jenkins returns 404 (or occasionally 500/409) when the item already
        // left the queue to start executing or was already cancelled.
        Err(JenkinsError::NotFound(_)) => false,
        Err(e) => return Err(e),
    };
    let mut state = match crate::nodes::queue_item(c, queue_id).await {
        Ok(s) => Some(s),
        Err(JenkinsError::NotFound(_)) if post_ok => None,
        Err(e) if !post_ok => return Err(e),
        Err(_) => None,
    };
    // Bounded recheck when the first probe still reports `cancelled=false` without a build number.
    if state
        .as_ref()
        .is_some_and(|st| !st.cancelled && st.build_number.is_none())
    {
        tokio::time::sleep(std::time::Duration::from_millis(150)).await;
        if let Ok(rechecked) = crate::nodes::queue_item(c, queue_id).await {
            state = Some(rechecked);
        }
    }
    Ok(classify_queue_cancel_race(
        queue_id,
        post_ok,
        state.as_ref(),
    ))
}

/// Rebuild `number` the way Jenkins' own Rebuild button does
/// (`{build}/replay/rebuild`, workflow-cps: every Pipeline has it and it needs
/// only Job/Build): the same script and the same parameters, passwords
/// included (Jenkins copies them; Otto never sees them). The new build's
/// cause reads "Rebuilt #<number>". `NotFound` without Job/Build, or for a
/// job that is not a Pipeline.
pub async fn rebuild(c: &JenkinsClient, job: &str, number: u64) -> JResult<Triggered> {
    let reply = c
        .post_form(&format!("{}{number}/replay/rebuild", job_path(job)), &[])
        .await?;
    Ok(Triggered {
        queue_id: queue_id(reply.header("location")),
    })
}

/// What the Replay page offers for a build.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReplayForm {
    /// `true`: Run/Replay allowed (the form posts to `run`). `false`: only
    /// Rebuild (the user has Job/Build but not Run/Replay).
    pub can_replay: bool,
    /// The build's Jenkinsfile.
    pub main_script: String,
    /// Each loaded library / `load` script, by the name Jenkins keys it with.
    pub loaded_scripts: Vec<(String, String)>,
}

/// Decode the few HTML entities Jelly writes inside a `<textarea>`.
fn html_unescape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let Some(end) = rest.find(';').filter(|&e| e <= 10) else {
            out.push('&');
            rest = &rest[1..];
            continue;
        };
        let ent = &rest[1..end];
        let decoded = match ent {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => ent
                .strip_prefix("#x")
                .and_then(|h| u32::from_str_radix(h, 16).ok())
                .or_else(|| ent.strip_prefix('#').and_then(|d| d.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(ch) => {
                out.push(ch);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// The `<textarea name="_.X">…</textarea>` fields of the Replay page.
fn parse_replay_page(html: &str) -> ReplayForm {
    let can_replay = html.contains("action=\"run\"");
    let mut main_script = String::new();
    let mut loaded_scripts = Vec::new();
    let mut rest = html;
    while let Some(i) = rest.find("<textarea") {
        rest = &rest[i..];
        let Some(tag_end) = rest.find('>') else { break };
        let tag = &rest[..tag_end];
        let name = tag
            .split("name=\"_.")
            .nth(1)
            .and_then(|n| n.split('"').next())
            .unwrap_or_default()
            .to_string();
        let body_start = tag_end + 1;
        let Some(close) = rest[body_start..].find("</textarea>") else {
            break;
        };
        let body = html_unescape(&rest[body_start..body_start + close]);
        rest = &rest[body_start + close..];
        match name.as_str() {
            "" => {}
            "mainScript" => main_script = body,
            _ => loaded_scripts.push((name, body)),
        }
    }
    ReplayForm {
        can_replay,
        main_script,
        loaded_scripts,
    }
}

/// Read the Replay page of a build: its scripts and whether this user may
/// replay. `NotFound` when the user has neither Replay nor Build.
pub async fn replay_form(c: &JenkinsClient, job: &str, number: u64) -> JResult<ReplayForm> {
    let reply = c.get(&format!("{}{number}/replay/", job_path(job))).await?;
    Ok(parse_replay_page(&reply.text()))
}

/// Replay `number` with `main_script` (and edited library scripts by name;
/// every other loaded script is sent unchanged — Jenkins needs them all).
/// The new build's cause reads "Replayed #<number>".
pub async fn replay(
    c: &JenkinsClient,
    job: &str,
    number: u64,
    main_script: &str,
    edited: &[(String, String)],
) -> JResult<()> {
    let form = replay_form(c, job, number).await?;
    if !form.can_replay {
        return Err(JenkinsError::Permission(format!(
            "\"{}\" may rebuild {job} but not replay it (Run/Replay permission). Ask a Jenkins admin for it, or rebuild instead.",
            c.username()
        )));
    }
    let mut json = serde_json::Map::new();
    json.insert("mainScript".into(), main_script.into());
    for (name, original) in &form.loaded_scripts {
        let text = edited
            .iter()
            .find(|(n, _)| n == name)
            .map_or(original, |(_, t)| t);
        json.insert(name.clone(), text.as_str().into());
    }
    let body = serde_json::Value::Object(json).to_string();
    match c
        .post_form(
            &format!("{}{number}/replay/run", job_path(job)),
            &[("json".into(), body)],
        )
        .await
    {
        // Jenkins answers the run with a redirect to the job: one the client
        // does not follow (another origin) still means the replay was taken.
        Ok(_) | Err(JenkinsError::Redirected(_)) => Ok(()),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queue_id_comes_from_the_location() {
        assert_eq!(
            queue_id(Some("http://127.0.0.1:18080/queue/item/7/")),
            Some(7)
        );
        assert_eq!(queue_id(Some("/job/x/")), None);
        assert_eq!(queue_id(None), None);
    }

    #[test]
    fn replay_page_scripts_are_read_and_unescaped() {
        let html = r#"<form method="POST" name="config" action="run"><textarea name="_.mainScript" rows="49">echo &quot;a &amp;&amp; b&quot; &lt;x&gt; &#39;q&#39;</textarea>
            <textarea checkDependsOn="" name="_.sayHello" rows="5">def call() {}</textarea></form>"#;
        let f = parse_replay_page(html);
        assert!(f.can_replay);
        assert_eq!(f.main_script, "echo \"a && b\" <x> 'q'");
        assert_eq!(
            f.loaded_scripts,
            vec![("sayHello".to_string(), "def call() {}".to_string())]
        );
        let rebuild = parse_replay_page(r#"<form method="POST" name="rebuild" action="rebuild">"#);
        assert!(!rebuild.can_replay);
        assert_eq!(html_unescape("a & b &bogus; &#x41;"), "a & b &bogus; A");
    }

    #[test]
    fn queue_cancel_race_classification_distinguishes_started_vs_cancelled() {
        let started_state = crate::nodes::QueueState {
            item: crate::nodes::QueueItem {
                id: 91,
                task: "team/payments".into(),
                why: None,
                blocked: false,
                stuck: false,
                in_queue_since: 1_700_000_000_000,
            },
            cancelled: false,
            build_number: Some(142),
        };
        let race = classify_queue_cancel_race(91, false, Some(&started_state));
        assert_eq!(
            race,
            QueueCancelOutcome::AlreadyStarted {
                queue_id: 91,
                task: "team/payments".into(),
                build_number: 142,
                abort_available: true,
                message: "Queue item #91 (team/payments) already started as build #142; abort the running build instead.".into(),
            }
        );

        let clean_state = crate::nodes::QueueState {
            item: started_state.item.clone(),
            cancelled: true,
            build_number: None,
        };
        assert_eq!(
            classify_queue_cancel_race(91, true, Some(&clean_state)),
            QueueCancelOutcome::Cancelled {
                queue_id: 91,
                task: Some("team/payments".into()),
            }
        );
        assert_eq!(
            classify_queue_cancel_race(91, false, Some(&clean_state)),
            QueueCancelOutcome::AlreadyCancelled {
                queue_id: 91,
                task: Some("team/payments".into()),
            }
        );

        // 404 + probe showing cancelled=false without a build_number must NOT claim Cancelled.
        let still_queued = crate::nodes::QueueState {
            item: started_state.item.clone(),
            cancelled: false,
            build_number: None,
        };
        let sq = classify_queue_cancel_race(91, false, Some(&still_queued));
        assert!(
            matches!(sq, QueueCancelOutcome::StillQueued { queue_id: 91, .. }),
            "expected StillQueued, got {sq:?}"
        );

        // 404 + no probe state must return PendingRecheck, not Cancelled.
        let unknown = classify_queue_cancel_race(91, false, None);
        assert!(
            matches!(
                unknown,
                QueueCancelOutcome::PendingRecheck { queue_id: 91, .. }
            ),
            "expected PendingRecheck, got {unknown:?}"
        );
    }
}
