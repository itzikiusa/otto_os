use super::*;
use otto_core::new_id;
use otto_state::{NewIssueAccount, UsersRepo};
use std::sync::atomic::{AtomicUsize, Ordering};

fn pending() -> Receipt {
    Receipt::Pending {
        project_key: "TEAM".into(),
        attempt_id: "initial".into(),
        can_retry: false,
    }
}

#[test]
fn only_the_current_attempt_can_attach_a_ticket_in_the_original_project() {
    assert!(verify_target(pending(), "initial", "TEAM-12").is_ok());
    for key in ["TEAM", "OTHER-12", "TEAM-12/extra", "TEAMX-12"] {
        assert!(matches!(
            verify_target(pending(), "initial", key),
            Err(Error::Invalid(_))
        ));
    }
    for changed in [
        pending(),
        Receipt::Clear,
        Receipt::Linked {
            key: "TEAM-9".into(),
        },
    ] {
        assert!(matches!(
            verify_target(changed, "outdated", "TEAM-12"),
            Err(Error::Conflict(_))
        ));
    }
}

#[tokio::test]
async fn two_submissions_a_lost_reply_and_a_reopen_issue_one_create() {
    let dir = std::env::temp_dir().join(format!("otto-receipt-{}", new_id()));
    std::fs::create_dir(&dir).unwrap();
    let db = dir.join("fixture.sqlite");
    let pool = otto_state::open(&db).await.unwrap();
    let user = AuthUser(
        UsersRepo::new(pool.clone())
            .create("owner", "", "Owner", false)
            .await
            .unwrap(),
    );
    let repo = IssuesRepo::new(pool.clone());
    let account = repo
        .create_account(NewIssueAccount {
            user_id: user.0.id.clone(),
            provider: IssueProviderKind::Jira,
            label: "Example".into(),
            email: "test@example.invalid".into(),
            token_ref: "unused".into(),
            base_url: "https://example.invalid/".into(),
            token_expires_at: None,
        })
        .await
        .unwrap();
    let id = "a".repeat(64);
    let identity = scope(&account, &user, &id).unwrap();
    assert!(scope(&account, &user, "invalid").is_err());
    assert!(scope(&account, &user, &id.to_uppercase()).is_err());
    let calls = AtomicUsize::new(0);
    let create = || async {
        calls.fetch_add(1, Ordering::SeqCst);
        tokio::task::yield_now().await;
        Ok(linked(&identity, "TEAM-12".into()))
    };
    let (a, b) = tokio::join!(
        submit(&repo, &identity, "TEAM", None, create()),
        submit(&repo, &identity, "TEAM", None, create())
    );
    assert!(matches!(
        (a, b),
        (Ok(_), Err(Error::Conflict(_))) | (Err(Error::Conflict(_)), Ok(_))
    ));
    drop(repo);
    pool.close().await;
    let pool = otto_state::open(&db).await.unwrap();
    let repo = IssuesRepo::new(pool.clone());
    assert!(matches!(
        submit(&repo, &identity, "TEAM", None, create()).await,
        Err(Error::Conflict(_))
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert_eq!(
        repo.read_follow_up(&identity).await.unwrap(),
        Receipt::Linked {
            key: "TEAM-12".into()
        }
    );

    // A field rejected before dispatch is safe to correct. After a lost
    // provider reply, the state must stay pending, even across another click.
    let second_id = "b".repeat(64);
    let other = scope(&account, &user, &second_id).unwrap();
    let rejected = async { Err(Error::Invalid("Missing field".into())) };
    assert!(submit(&repo, &other, "TEAM", None, rejected).await.is_err());
    assert_eq!(repo.read_follow_up(&other).await.unwrap(), Receipt::Clear);
    let lost = async { Err(Error::Upstream("Unknown result".into())) };
    assert!(submit(&repo, &other, "TEAM", None, lost).await.is_err());
    assert!(matches!(
        submit(&repo, &other, "TEAM", None, create()).await,
        Err(Error::Conflict(_))
    ));
    assert!(matches!(
        repo.read_follow_up(&other).await.unwrap(),
        Receipt::Pending {
            can_retry: false,
            ..
        }
    ));
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    pool.close().await;
    tokio::fs::remove_dir_all(dir).await.unwrap();
}
