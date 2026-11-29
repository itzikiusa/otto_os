use super::*;
use crate::slack_api::tests::mock;
use serde_json::json;

fn count(calls: &mock::Calls, method: &str) -> usize {
    mock::methods(calls).iter().filter(|m| *m == method).count()
}

async fn api(replies: Vec<(&str, Value)>) -> (SlackApi, mock::Calls) {
    let (base, calls) = mock::serve(replies, "").await;
    (SlackApi::with_base("xoxb-test", base), calls)
}

#[tokio::test]
async fn a_channel_message_names_the_person_the_channel_and_links_the_message() {
    let (api, calls) = api(vec![
        ("users.info", json!({"ok": true, "user": {"id": "U1", "name": "dana",
            "profile": {"display_name": "", "real_name": "Dana Levi"}}})),
        ("conversations.info", json!({"ok": true, "channel": {"id": "C1", "name": "payments"}})),
        ("chat.getPermalink", json!({"ok": true, "permalink": "https://acme.slack.com/archives/C1/p1700000000000100"})),
    ])
    .await;
    let want = OriginNames {
        user_name: Some("Dana Levi".into()),
        channel_name: Some("#payments".into()),
        permalink: Some("https://acme.slack.com/archives/C1/p1700000000000100".into()),
    };
    let got = resolve(
        &api,
        "ws-names",
        Some("U1"),
        Some("C1"),
        Some("1700000000.000100"),
    )
    .await;
    assert_eq!(got, want);
    assert_eq!(mock::params(&calls, "users.info")["user"], "U1");
    assert_eq!(
        mock::params(&calls, "chat.getPermalink")["message_ts"],
        "1700000000.000100"
    );
    // Cached: a second page asks Slack nothing.
    assert_eq!(
        resolve(
            &api,
            "ws-names",
            Some("U1"),
            Some("C1"),
            Some("1700000000.000100")
        )
        .await,
        want
    );
    for m in ["users.info", "conversations.info", "chat.getPermalink"] {
        assert_eq!(count(&calls, m), 1, "{m}: one request per id");
    }
}

#[tokio::test]
async fn concurrent_pages_share_one_request_per_id() {
    let (api, calls) = api(vec![(
        "users.info",
        json!({"ok": true, "user": {"id": "U1", "name": "dana", "profile": {"display_name": "Dana"}}}),
    )])
    .await;
    let (a, b) = tokio::join!(
        resolve(&api, "ws-concurrent", Some("U1"), None, None),
        resolve(&api, "ws-concurrent", Some("U1"), None, None),
    );
    assert_eq!(
        (a.user_name.as_deref(), b.user_name.as_deref()),
        (Some("Dana"), Some("Dana"))
    );
    assert_eq!(count(&calls, "users.info"), 1);
    // Another id is its own request.
    resolve(&api, "ws-concurrent", Some("U2"), None, None).await;
    assert_eq!(count(&calls, "users.info"), 2);
}

#[tokio::test]
async fn a_dm_is_the_other_person_a_group_dm_its_members_a_private_channel_its_name() {
    let user = (
        "users.info",
        json!({"ok": true, "user": {"id": "U9", "name": "avi", "profile": {"real_name": "Avi Cohen"}}}),
    );
    let (dm, calls) = api(vec![
        (
            "conversations.info",
            json!({"ok": true, "channel": {"id": "D1", "is_im": true, "user": "U9"}}),
        ),
        user.clone(),
    ])
    .await;
    assert_eq!(
        resolve(&dm, "ws-dm", None, Some("D1"), None)
            .await
            .channel_name
            .as_deref(),
        Some("Avi Cohen")
    );
    assert_eq!(mock::params(&calls, "users.info")["user"], "U9");

    let (group, _) = api(vec![(
        "conversations.info",
        json!({"ok": true, "channel": {"id": "G1", "is_mpim": true, "name": "mpdm-dana--avi--eli-1"}}),
    )])
    .await;
    assert_eq!(
        resolve(&group, "ws-mpim", None, Some("G1"), None)
            .await
            .channel_name
            .as_deref(),
        Some("dana, avi, eli")
    );

    let (private, _) = api(vec![(
        "conversations.info",
        json!({"ok": true, "channel": {"id": "G2", "is_private": true, "name": "ops"}}),
    )])
    .await;
    assert_eq!(
        resolve(&private, "ws-private", None, Some("G2"), None)
            .await
            .channel_name
            .as_deref(),
        Some("#ops")
    );
}

#[tokio::test]
async fn a_missing_scope_or_an_error_keeps_the_ids_and_is_not_retried_per_page() {
    let (api, calls) = api(vec![
        (
            "users.info",
            json!({"ok": false, "error": "missing_scope", "needed": "users:read"}),
        ),
        (
            "conversations.info",
            json!({"ok": false, "error": "channel_not_found"}),
        ),
        (
            "chat.getPermalink",
            json!({"ok": false, "error": "message_not_found"}),
        ),
    ])
    .await;
    for _ in 0..2 {
        let got = resolve(&api, "ws-errors", Some("U1"), Some("C1"), Some("1.1")).await;
        assert_eq!(got, OriginNames::default());
    }
    for m in ["users.info", "conversations.info", "chat.getPermalink"] {
        assert_eq!(count(&calls, m), 1, "{m}: a failure is cached too");
    }
}

#[tokio::test]
async fn slack_unreachable_keeps_the_ids() {
    // Nothing listens there.
    let api = SlackApi::with_base("xoxb-test", "http://127.0.0.1:9/api");
    let got = resolve(&api, "ws-down", Some("U1"), Some("C1"), Some("1.1")).await;
    assert_eq!(got, OriginNames::default());
}

#[tokio::test]
async fn a_permalink_that_is_not_https_is_dropped() {
    let (api, _) = api(vec![(
        "chat.getPermalink",
        json!({"ok": true, "permalink": "javascript:alert(1)"}),
    )])
    .await;
    assert_eq!(
        resolve(&api, "ws-link", None, Some("C1"), Some("1.1"))
            .await
            .permalink,
        None
    );
}
