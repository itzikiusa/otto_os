//! A channel name alone cannot bind a delayed approval. Snapshot a sorted
//! roster at proposal time, then query Slack again with the actual sending
//! credential immediately before the write. Never retain member names or IDs.
use super::*;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Audience {
    channel: String,
    count: usize,
    digest: String,
}

impl Audience {
    async fn read(api: &SlackApi, channel: &str) -> Result<Self, Error> {
        let mut members = std::collections::BTreeSet::new();
        let mut cursor = String::new();
        // Both a partial page walk and an inaccessible roster must hold
        // the post. Never substitute a cached directory or a member count.
        let incomplete = || {
            Error::Conflict(
                "Slack audience unavailable. Check channel access and review the draft again."
                    .into(),
            )
        };
        for _ in 0..50 {
            let mut params = vec![("channel", channel.to_owned()), ("limit", "200".into())];
            if !cursor.is_empty() {
                params.push(("cursor", cursor.clone()));
            }
            let page = api
                .call("conversations.members", &params)
                .await
                .map_err(slack_api::SlackError::into_otto)?;
            for id in page["members"].as_array().ok_or_else(incomplete)? {
                let id = id
                    .as_str()
                    .filter(|s| !s.is_empty() && s.bytes().all(|c| c.is_ascii_alphanumeric()))
                    .ok_or_else(incomplete)?;
                members.insert(id.to_owned());
            }
            cursor = page["response_metadata"]["next_cursor"]
                .as_str()
                .ok_or_else(incomplete)?
                .trim()
                .to_owned();
            if cursor.is_empty() {
                if members.is_empty() {
                    return Err(incomplete());
                }
                let count = members.len();
                let ids = members.into_iter().collect::<Vec<_>>().join("\n");
                return Ok(Self {
                    channel: channel.to_string(),
                    count,
                    digest: otto_core::text::bytes_sha256(ids.as_bytes()),
                });
            }
        }
        Err(incomplete())
    }

    pub(super) async fn recheck(&self, api: &SlackApi, channel: &str) -> Result<(), Error> {
        if self.channel != channel {
            return Err(Error::Conflict(
                "Slack channel changed. Review the draft again.".into(),
            ));
        }
        let now = Self::read(api, channel).await?;
        if self != &now {
            let detail = if self.count == now.count {
                format!("different members, {} total", now.count)
            } else {
                format!("{} members at review, {} now", self.count, now.count)
            };
            return Err(Error::Conflict(format!(
                "Draft held. Slack channel {channel} has {detail}. Review the current audience before posting."
            )));
        }
        Ok(())
    }
}

/// The caller already resolved handles and channel names in the same
/// workspace. Direct messages are identity-bound and have no channel roster.
pub(super) async fn capture(
    s: &dyn ChannelsCtx,
    auth: &AuthContext,
    write: &mut SlackWrite,
) -> Result<(), Error> {
    let args = &write.arguments;
    let channel = args["channel"].as_str().unwrap_or_default();
    if !channel.starts_with(['C', 'G']) {
        return Ok(());
    }
    let ws = args["workspace_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let (api, _) = identity(
        s,
        &ws,
        &AuthUser(auth.effective_user.clone()),
        auth,
        args["slack_member_id"].is_string(),
        args["team"].as_str(),
    )
    .await?;
    let audience = Audience::read(&api, channel).await?;
    write.display.push_str(&format!(
        "Channel membership at review: {}. Otto checks again before sending. ",
        audience.count
    ));
    write.arguments["slack_audience"] = json!(audience);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::slack_api::tests::mock;

    async fn fixture(ids: Value) -> SlackApi {
        let (base, _) = mock::serve(
            vec![(
                "conversations.members",
                json!({"ok": true, "members": ids, "response_metadata": {"next_cursor": ""}}),
            )],
            "",
        )
        .await;
        SlackApi::with_base("fixture", base)
    }

    #[tokio::test]
    async fn a_delayed_release_holds_for_a_guest_or_member_swap() {
        let first = fixture(json!(["U1", "U2"])).await;
        let reviewed = Audience::read(&first, "C1").await.unwrap();
        assert!(!json!(&reviewed).to_string().contains("U1"));
        reviewed
            .recheck(&fixture(json!(["U2", "U1"])).await, "C1")
            .await
            .unwrap();
        let guest = fixture(json!(["U1", "U2", "WGuest"])).await;
        let held = reviewed.recheck(&guest, "C1").await.unwrap_err();
        assert!(held.to_string().contains("2 members at review, 3 now"));
        assert!(reviewed
            .recheck(&fixture(json!(["U1", "WGuest"])).await, "C1")
            .await
            .is_err());
        assert!(reviewed.recheck(&first, "C2").await.is_err());
        assert!(reviewed
            .recheck(&fixture(Value::Null).await, "C1")
            .await
            .is_err());
    }
}
