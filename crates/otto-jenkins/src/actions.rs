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
}
