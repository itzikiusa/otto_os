//! Shared report + delivery helpers for the recurring-agent engines
//! (`scheduled_tasks_engine`, `personal_agents_engine`).
//!
//! Extracted verbatim from `scheduled_tasks_engine` so both engines drive the
//! SAME summary extraction, notify-on-change hashing, report writing, and
//! destination delivery (Slack/Telegram/email/webhook) — one implementation,
//! two callers. Behavior is unchanged; the scheduled-tasks engine re-exports
//! these under its old paths.

use otto_core::domain::Channel;
use otto_core::{Error, Result};
use serde_json::Value;

use otto_channels::improve_notify::build_adapter;
use otto_channels::{Adapter, GmailSender, WebhookAdapter};
use otto_state::{EmailSendersRepo, IntegrationsRepo};

use crate::AutomationCtx;

/// Extract the short summary from a report: everything up to the first `---`/`***`
/// horizontal rule, else the first ~800 characters. Always trimmed.
pub fn extract_summary(report: &str) -> String {
    let trimmed = report.trim();
    let end = trimmed
        .char_indices()
        .nth(800)
        .map_or(trimmed.len(), |(i, _)| i);
    let prefix = &trimmed[..end];
    let mut cut = 0;
    for line in prefix.split_inclusive('\n') {
        let rule = line.trim();
        // Only a whole rule separates the summary. A line starting with
        // emphasis or a diff header can carry the most important finding.
        let complete_line = line.ends_with('\n') || end == trimmed.len();
        if cut > 0
            && complete_line
            && rule.len() >= 3
            && (rule.bytes().all(|b| b == b'-') || rule.bytes().all(|b| b == b'*'))
        {
            return prefix[..cut].trim_end().to_string();
        }
        cut += line.len();
    }
    if end == trimmed.len() {
        trimmed.to_string()
    } else {
        format!("{}…", prefix.trim_end())
    }
}

/// The text posted alongside the report attachment.
pub fn delivery_message(name: &str, summary: &str) -> String {
    format!("*{name}*\n\n{summary}")
}

/// The destination tag (`none` when absent/blank).
pub fn destination_kind(dest: &Value) -> &str {
    dest.get("type").and_then(Value::as_str).unwrap_or("none")
}

/// Normalised content hash for notify-on-change — collapses whitespace so a
/// re-run with only formatting noise still counts as "unchanged". SHA-256
/// (first 8 bytes, hex): the value is PERSISTED, so it must be stable across
/// Rust releases — `DefaultHasher`'s SipHash is not (S3-11), and a toolchain
/// bump would have re-delivered every unchanged report.
///
/// VERSIONED (`s1:` prefix, S3-307): stored values written before the switch
/// are unprefixed 16-hex SipHash (or, briefly, unprefixed SHA-256) — compare a
/// stored value with [`report_hash_matches`], never with `==`, so the upgrade
/// itself doesn't re-deliver every unchanged report once.
pub fn report_hash(report: &str) -> String {
    format!("{REPORT_HASH_V1}{}", sha256_16_normalized(report))
}

/// The current [`report_hash`] version prefix.
const REPORT_HASH_V1: &str = "s1:";

/// Stream whitespace-delimited tokens directly into SHA-256 without building a
/// normalized intermediate `String` or `Vec<&str>`.
fn sha256_16_normalized(report: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    let mut first = true;
    for tok in report.split_whitespace() {
        if !first {
            hasher.update(b" ");
        }
        first = false;
        hasher.update(tok.as_bytes());
    }
    hex::encode(&hasher.finalize()[..8])
}

/// Does a STORED notify-on-change hash (`last_ok_report_hash`) describe the
/// same content as `report`? A versioned value compares exactly; a legacy
/// unprefixed value is matched against both algorithms it may have been
/// written with — the pre-S3-11 `DefaultHasher` (stable within the toolchain
/// that wrote it) and the brief unprefixed SHA-256 — so the first run after
/// the upgrade still recognises an unchanged report (S3-307).
pub fn report_hash_matches(stored: &str, report: &str) -> bool {
    let digest = sha256_16_normalized(report);
    if let Some(rest) = stored.strip_prefix(REPORT_HASH_V1) {
        return rest == digest;
    }
    if stored == digest {
        return true;
    }
    use std::hash::{Hash, Hasher};
    let mut normalized = String::with_capacity(report.len());
    for (i, tok) in report.split_whitespace().enumerate() {
        if i > 0 {
            normalized.push(' ');
        }
        normalized.push_str(tok);
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    normalized.hash(&mut h);
    stored == format!("{:016x}", h.finish())
}

/// Append the "write your report to FILE" instruction (codex/agy write no
/// transcript, so the file is the reliable capture path; claude's JSONL is a
/// fallback handled by the watcher).
pub fn augment_report_prompt(base: &str, out_path: &str) -> String {
    format!(
        "{base}\n\n---\nWhen you have finished ALL work, write your COMPLETE Markdown report \
         (and nothing else) to the sibling temporary file:\n\n{out_path}.tmp\n\n\
         Close that file, then publish it with an atomic rename to the absolute final path \
         {out_path}, replacing any existing file. Never write directly to the final path. \
         The atomic rename is your LAST action; do no further work after publishing."
    )
}

/// Write the report file atomically (sibling temp file + rename), creating
/// parent directories.
pub async fn write_report(abs: &std::path::Path, report: &str) -> Result<()> {
    if let Some(parent) = abs.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| Error::Internal(format!("create report dir: {e}")))?;
    }
    let file_name = abs
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("report.md");
    let tmp = abs.with_file_name(format!(".{file_name}.{}.tmp", otto_core::new_id()));
    if let Err(e) = tokio::fs::write(&tmp, report).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(Error::Internal(format!("write report: {e}")));
    }
    if let Err(e) = tokio::fs::rename(&tmp, abs).await {
        let _ = tokio::fs::remove_file(&tmp).await;
        return Err(Error::Internal(format!("publish report: {e}")));
    }
    Ok(())
}

/// Deliver a report to a `{type: none|slack|telegram|email|webhook, …}`
/// destination on behalf of `owner` (needed to resolve a verified email
/// sender). Returns `(delivered, error?)`. The delivered text + attachment are
/// redacted (the report leaves the machine). Best-effort by contract: the
/// report is stored regardless.
pub async fn deliver_destination(
    ctx: &dyn AutomationCtx,
    workspace_id: &str,
    owner: Option<&str>,
    name: &str,
    destination: &Value,
    summary: &str,
    report: &str,
) -> (bool, Option<String>) {
    let kind = destination_kind(destination);
    if kind == "none" {
        return (false, None);
    }
    let msg = otto_core::redact::redact_text(&delivery_message(name, summary)).value;
    let report_bytes = otto_core::redact::redact_text(report).value.into_bytes();
    match kind {
        "slack" | "telegram" => {
            deliver_channel(ctx, workspace_id, destination, kind, &msg, &report_bytes).await
        }
        "email" => deliver_email(ctx, owner, destination, name, &msg, &report_bytes).await,
        "webhook" => {
            let url = destination.get("url").and_then(Value::as_str).unwrap_or("");
            match deliver_webhook_observed(url, &msg, "report.md", &report_bytes).await {
                Ok(WebhookSend::Complete) => (true, None),
                Ok(WebhookSend::BodyOnly { attachment }) => (true, Some(attachment)),
                Err(e) => (false, Some(e.to_string())),
            }
        }
        other => (false, Some(format!("unknown destination type '{other}'"))),
    }
}

async fn deliver_channel(
    ctx: &dyn AutomationCtx,
    workspace_id: &str,
    destination: &Value,
    kind: &str,
    msg: &str,
    bytes: &[u8],
) -> (bool, Option<String>) {
    let channel = match kind {
        "slack" => Channel::Slack,
        "telegram" => Channel::Telegram,
        _ => return (false, Some(format!("bad channel '{kind}'"))),
    };
    let integ = match IntegrationsRepo::new(ctx.pool().clone())
        .get(&workspace_id.to_string(), channel)
        .await
    {
        Ok(Some(i)) => i,
        Ok(None) => {
            return (
                false,
                Some(format!(
                    "no {kind} integration configured for the workspace"
                )),
            )
        }
        Err(e) => return (false, Some(e.to_string())),
    };
    let chat = destination
        .get("chat_id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(&integ.channel_id)
        .to_string();
    if chat.trim().is_empty() {
        return (false, Some("no destination chat configured".into()));
    }
    // One adapter (one Keychain read, the shared HTTP pool) for the message and
    // its attachment.
    let Some(adapter) = build_adapter(ctx.secrets(), &integ).await else {
        return (
            false,
            Some("channel send failed (bot token missing or API error)".into()),
        );
    };
    if let Err(e) = adapter.send_formatted(&chat, None, msg).await {
        return (
            false,
            Some(format!(
                "channel send failed: {}",
                otto_core::redact::redact_text(&e.to_string()).value
            )),
        );
    }
    if let Err(e) = adapter.upload(&chat, None, "report.md", bytes).await {
        return (
            true,
            Some(format!("message sent but attachment upload failed: {e}")),
        );
    }
    (true, None)
}

async fn deliver_email(
    ctx: &dyn AutomationCtx,
    owner: Option<&str>,
    destination: &Value,
    name: &str,
    msg: &str,
    bytes: &[u8],
) -> (bool, Option<String>) {
    let Some(to) = destination
        .get("to")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return (false, Some("email destination is missing 'to'".into()));
    };
    let Some(owner) = owner.filter(|s| !s.is_empty()) else {
        return (
            false,
            Some("no owner to resolve a verified email sender".into()),
        );
    };
    let sender = match EmailSendersRepo::new(ctx.pool().clone()).get(owner).await {
        Ok(Some(s)) if s.verified_at.is_some() => s,
        Ok(_) => return (false, Some("no verified email sender for the owner".into())),
        Err(e) => return (false, Some(e.to_string())),
    };
    let pw = match otto_core::secrets::get_async(ctx.secrets(), &sender.secret_ref).await {
        Ok(Some(p)) => p,
        _ => {
            return (
                false,
                Some("email app password unavailable in keychain".into()),
            )
        }
    };
    let subject = destination
        .get("subject")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let mut out = String::with_capacity(name.len() + 7);
            for (i, w) in name.split_whitespace().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                out.push_str(w);
            }
            out.push_str(" report");
            out
        });
    let mailer = GmailSender::new(sender.gmail_address, pw);
    match mailer
        .send_with_attachment(to, &subject, msg, "report.md", bytes)
        .await
    {
        Ok(()) => (true, None),
        Err(e) => (false, Some(e.to_string())),
    }
}

/// How far a webhook send got. The body and the attachment are separate
/// requests; a failed attachment must not look like the body never left.
enum WebhookSend {
    Complete,
    BodyOnly { attachment: String },
}

/// POST the report to a user-supplied URL via `WebhookAdapter`, which runs the
/// `otto_netguard` SSRF check + redirect policy before every request.
/// Callers that need the partial result use [`deliver_webhook_observed`].
pub async fn deliver_webhook(url: &str, text: &str, filename: &str, bytes: &[u8]) -> Result<()> {
    match deliver_webhook_observed(url, text, filename, bytes).await? {
        WebhookSend::Complete => Ok(()),
        WebhookSend::BodyOnly { attachment } => {
            Err(Error::Upstream(format!("webhook attachment: {attachment}")))
        }
    }
}

async fn deliver_webhook_observed(
    url: &str,
    text: &str,
    filename: &str,
    bytes: &[u8],
) -> Result<WebhookSend> {
    if url.trim().is_empty() {
        return Err(Error::Invalid(
            "webhook destination is missing 'url'".into(),
        ));
    }
    let adapter = WebhookAdapter::new(Some(url.to_string()));
    adapter
        .send_formatted("scheduled-task", None, text)
        .await
        .map_err(|e| Error::Upstream(format!("webhook delivery: {e}")))?;
    match adapter
        .upload("scheduled-task", None, filename, bytes)
        .await
    {
        Ok(()) => Ok(WebhookSend::Complete),
        Err(e) => Ok(WebhookSend::BodyOnly {
            attachment: format!("message sent but attachment upload failed: {e}"),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::{augment_report_prompt, report_hash, report_hash_matches};

    #[test]
    fn summary_requires_a_standalone_rule_and_accepts_indentation() {
        for text in ["***Critical*** incident", "--- a/file.rs"] {
            let report = format!("Status\n{text}\n  ---  \nDetails");
            assert_eq!(super::extract_summary(&report), format!("Status\n{text}"));
        }
        assert_eq!(
            super::extract_summary("Summary\r\n***\r\nDetails"),
            "Summary"
        );
    }

    #[test]
    fn recovery_report_prompt_publishes_atomically_as_last_action() {
        let prompt = augment_report_prompt("do the work", "/tmp/report.md");
        assert!(prompt.contains("/tmp/report.md.tmp"));
        assert!(prompt.contains("atomic rename"));
        assert!(prompt.contains("LAST action"));
    }

    /// S3-11: the persisted notify-on-change hash is a fixed algorithm — this
    /// exact value must never change across toolchains — and whitespace-only
    /// differences still hash equal.
    #[test]
    fn report_hash_is_stable_and_whitespace_insensitive() {
        assert_eq!(report_hash("hello world"), "s1:b94d27b9934d3e08");
        assert_eq!(
            report_hash("  hello\n\n world \t"),
            report_hash("hello world")
        );
        assert_ne!(report_hash("hello world"), report_hash("hello  worlds"));
    }

    /// S3-307: a legacy (unprefixed) stored hash — SipHash from before S3-11
    /// or the brief unprefixed SHA-256 — still counts as "unchanged" for the
    /// same content, so the upgrade doesn't re-deliver every report once.
    #[test]
    fn report_hash_matches_legacy_values() {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        "hello world".hash(&mut h);
        let siphash = format!("{:016x}", h.finish());
        for stored in [siphash.as_str(), "b94d27b9934d3e08", "s1:b94d27b9934d3e08"] {
            assert!(report_hash_matches(stored, " hello\n world"), "{stored}");
            assert!(!report_hash_matches(stored, "hello worlds"), "{stored}");
        }
        assert!(report_hash_matches(&report_hash("x  y"), "x y"));
        assert!(!report_hash_matches("s1:b94d27b9934d3e09", "hello world"));
    }

    #[tokio::test]
    async fn write_report_publishes_atomically_and_leaves_no_temp_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("report.md");
        super::write_report(&path, "# v1\n").await.unwrap();
        assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), "# v1\n");
        super::write_report(&path, "# v2\n").await.unwrap();
        assert_eq!(tokio::fs::read_to_string(&path).await.unwrap(), "# v2\n");
        let mut rd = tokio::fs::read_dir(path.parent().unwrap()).await.unwrap();
        let mut entries = Vec::new();
        while let Some(entry) = rd.next_entry().await.unwrap() {
            entries.push(entry.file_name().to_string_lossy().into_owned());
        }
        assert_eq!(entries, vec!["report.md"]);
    }
}
