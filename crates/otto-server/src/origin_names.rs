//! Names for workflow runs' origins (who started a run, and where): the
//! Slack person and conversation and the message's permalink, resolved by the
//! daemon through the workspace's Slack bot ([`otto_channels::slack_names`]:
//! its cache, one request per id) and never from the browser; a person's run
//! from Otto shows their display name. Names are stored in the run's input
//! when a chat run is created ([`for_input`]); runs from before that are
//! filled on read ([`fill`]). Telegram updates carry the sender's name, which
//! the trigger stores itself; Telegram chats keep their id.

use std::collections::HashMap;
use std::time::Duration;

use otto_channels::slack_api::SlackApi;
use otto_channels::slack_names::{self, OriginNames};
use otto_core::workflows::{Origin, ORIGIN_USER_NAME};
use serde_json::Value;

use crate::state::ServerCtx;

/// Slack can't hold up a run's start or a page: past this the ids show (and
/// the lookup finishes into the cache for the next read).
const BUDGET: Duration = Duration::from_secs(3);

/// The workspace's Slack bot, when one is saved.
async fn slack(ctx: &ServerCtx, ws_id: &str) -> Option<SlackApi> {
    let token = otto_core::secrets::get_async(&ctx.secrets, &format!("chan-bot-{ws_id}-slack"))
        .await
        .ok()
        .flatten()
        .filter(|t| !t.trim().is_empty())?;
    Some(SlackApi::with_base(
        token,
        otto_channels::ChannelsCtx::slack_api_base(ctx),
    ))
}

/// The names to store in a Slack-started run's input (the sender's name is
/// skipped when the event carried it). Default for every other run.
pub(crate) async fn for_input(ctx: &ServerCtx, input: &Value) -> OriginNames {
    let s = |k: &str| {
        input
            .get(k)
            .and_then(Value::as_str)
            .filter(|v| !v.trim().is_empty())
    };
    let (Some("slack"), Some(ws)) = (s("channel"), s("origin_workspace_id")) else {
        return OriginNames::default();
    };
    let user = s("user").filter(|_| s(ORIGIN_USER_NAME).is_none());
    let chat = s("chat");
    let thread = s("thread");
    if user.is_none() && chat.is_none() && thread.is_none() {
        return OriginNames::default();
    }
    let Some(api) = slack(ctx, ws).await else {
        return OriginNames::default();
    };
    let names = slack_names::resolve(&api, ws, user, chat, thread);
    tokio::time::timeout(BUDGET, names)
        .await
        .unwrap_or_default()
}

/// Fill the names `origins` lack (runs created before names were stored):
/// Slack ids through the cached lookup, a person's display name from Otto.
/// `ts` is the triggering message, for its permalink (the run page only).
/// Bounded by the origins given — one page — and one lookup per id.
pub(crate) async fn fill(ctx: &ServerCtx, ws_id: &str, origins: Vec<(&mut Origin, Option<&str>)>) {
    let bare = |name: &Option<String>, id: &Option<String>| id.is_some() && name == id;
    let needs_slack = origins.iter().any(|(o, ts)| {
        o.source.as_deref() == Some("slack")
            && (bare(&o.user_name, &o.user_id)
                || bare(&o.channel_name, &o.channel_id)
                || (ts.is_some() && o.thread_url.is_none()))
    });
    let api = if needs_slack {
        slack(ctx, ws_id).await
    } else {
        None
    };
    let users = otto_state::UsersRepo::new(ctx.pool.clone());
    let mut people: HashMap<String, Option<String>> = HashMap::new();
    let mut lookups = Vec::new();
    for (o, ts) in origins {
        if o.kind == "manual" && o.user_name.is_none() {
            let Some(id) = o.user_id.clone() else {
                continue;
            };
            if !people.contains_key(&id) {
                let name = users.get(&id).await.ok().map(|u| u.display_name);
                people.insert(id.clone(), name.filter(|n| !n.trim().is_empty()));
            }
            o.user_name = people[&id].clone();
            continue;
        }
        let Some(api) = api
            .as_ref()
            .filter(|_| o.source.as_deref() == Some("slack"))
        else {
            continue;
        };
        let user = bare(&o.user_name, &o.user_id)
            .then(|| o.user_id.clone())
            .flatten();
        let chat = o.channel_id.clone();
        let want_chat = bare(&o.channel_name, &o.channel_id);
        let ts = ts.filter(|_| o.thread_url.is_none()).map(str::to_string);
        if user.is_none() && !want_chat && ts.is_none() {
            continue;
        }
        lookups.push(async move {
            let found = slack_names::resolve(
                api,
                ws_id,
                user.as_deref(),
                chat.as_deref().filter(|_| want_chat || ts.is_some()),
                ts.as_deref(),
            )
            .await;
            if let Some(n) = found.user_name {
                o.user_name = Some(n);
            }
            if let Some(n) = found.channel_name.filter(|_| want_chat) {
                o.channel_name = Some(n);
            }
            if let Some(u) = found.permalink {
                o.thread_url = Some(u);
            }
        });
    }
    let _ = tokio::time::timeout(BUDGET, futures_util::future::join_all(lookups)).await;
}
