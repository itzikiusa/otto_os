//! Account authorization. Bucket names are exact child identities; other AWS
//! operations require account-wide authority because their CLIs can fan out.
use axum::body::Body;
use otto_core::access::{AccessActor, AccessPolicy, ResourceKind, ResourceRef};
use otto_core::domain::{Capability, Feature, User};
use otto_core::{Error, Id, Result};
use otto_rbac::resource_access::ResourceAccess;
use otto_state::{DbPool, GrantsRepo};

pub fn validate_policy(policy: &AccessPolicy) -> Result<()> {
    otto_core::access::validate_policy(policy)?;
    for rule in &policy.rules {
        if let Some(children) = &rule.children {
            for child in children {
                let name = child.strip_prefix("bucket:").ok_or_else(|| {
                    Error::Invalid("AWS child scopes must be bucket:<name>".into())
                })?;
                if name.is_empty()
                    || name.len() > 63
                    || !name.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.'
                    })
                {
                    return Err(Error::Invalid("invalid bucket scope".into()));
                }
            }
            if rule
                .operations
                .iter()
                .chain(&rule.grantable_operations)
                .any(|op| {
                    !matches!(
                        op.as_str(),
                        "discover" | "s3_list" | "s3_read" | "s3_write" | "s3_delete"
                    )
                })
            {
                return Err(Error::Invalid(
                    "only S3 object operations support bucket scopes".into(),
                ));
            }
        }
    }
    Ok(())
}

/// Preloaded authorization context for evaluating one or many scopes against
/// a single AWS account without reloading caller grants, group memberships, or
/// the live policy per bucket.
pub struct AccountAuthorizer {
    user_id: Id,
    is_root: bool,
    disabled: bool,
    has_aws_view: bool,
    group_ids: Vec<Id>,
    policy: Option<AccessPolicy>,
    account_id: Id,
}

impl AccountAuthorizer {
    pub async fn load(pool: &DbPool, user: &User, id: &Id) -> Result<Self> {
        let has_aws_view = GrantsRepo::new(pool.clone())
            .capability_of(user, Feature::Aws)
            .await?
            >= Capability::View;
        if !has_aws_view {
            return Ok(Self {
                user_id: user.id.clone(),
                is_root: user.is_root,
                disabled: user.disabled,
                has_aws_view: false,
                group_ids: Vec::new(),
                policy: None,
                account_id: id.clone(),
            });
        }
        let repo = otto_state::resource_access::ResourceAccessRepo::new(pool.clone());
        let policy = match repo.get_live_policy(ResourceKind::AwsAccount, id).await {
            Ok(p) => Some(p),
            Err(Error::NotFound(_)) => None,
            Err(error) => return Err(error),
        };
        let group_ids = match &policy {
            Some(p)
                if !user.disabled
                    && !user.is_root
                    && p.mode != otto_core::access::AccessMode::Legacy =>
            {
                repo.groups_for_user(&user.id).await?
            }
            _ => Vec::new(),
        };
        Ok(Self {
            user_id: user.id.clone(),
            is_root: user.is_root,
            disabled: user.disabled,
            has_aws_view: true,
            group_ids,
            policy,
            account_id: id.clone(),
        })
    }

    pub fn allowed(&self, operation: &str, bucket: Option<&str>) -> Result<bool> {
        if !self.has_aws_view {
            return Ok(false);
        }
        let Some(policy) = &self.policy else {
            return Ok(false);
        };
        let resource = ResourceRef {
            kind: ResourceKind::AwsAccount,
            id: self.account_id.clone(),
            child: bucket.map(|b| format!("bucket:{b}")),
        };
        Ok(ResourceAccess::evaluate_policy(
            &self.user_id,
            self.is_root,
            self.disabled,
            &self.group_ids,
            policy,
            &resource,
            operation,
        )?
        .allowed)
    }
}

pub async fn allowed(
    pool: &DbPool,
    user: &User,
    id: &Id,
    operation: &str,
    bucket: Option<&str>,
) -> Result<bool> {
    AccountAuthorizer::load(pool, user, id)
        .await?
        .allowed(operation, bucket)
}

pub async fn check(
    pool: &DbPool,
    user: &User,
    id: &Id,
    operation: &str,
    bucket: Option<&str>,
) -> Result<()> {
    let authz = AccountAuthorizer::load(pool, user, id).await?;
    if !authz.allowed("discover", None)? {
        return Err(Error::NotFound("AWS account".into()));
    }
    if authz.allowed(operation, bucket)? {
        Ok(())
    } else {
        Err(Error::Forbidden(format!(
            "AWS account does not allow {operation}"
        )))
    }
}

/// Creator rules cannot exceed that creator's current feature authority.
pub async fn initialize(pool: &DbPool, user: &User, id: &Id) -> Result<()> {
    let grants = GrantsRepo::new(pool.clone());
    let mut cap_cache: Vec<(Feature, Capability)> = Vec::with_capacity(7);
    let mut operations = Vec::new();
    for op in otto_core::access::operations_for(ResourceKind::AwsAccount) {
        let (feature, needed) = match *op {
            "discover" | "metrics" => (Feature::Aws, Capability::View),
            "configure" | "manage_access" => (Feature::Aws, Capability::Admin),
            "s3_list" | "s3_read" => (Feature::AwsS3, Capability::View),
            "s3_buckets" => (Feature::AwsS3, Capability::Admin),
            "s3_write" | "s3_delete" => (Feature::AwsS3, Capability::Edit),
            "ec2_view" => (Feature::AwsEc2, Capability::View),
            "ec2_start" | "ec2_stop" | "ec2_reboot" | "ec2_terminate" => {
                (Feature::AwsEc2, Capability::Edit)
            }
            "sqs_view" => (Feature::AwsSqs, Capability::View),
            // A receive bumps the receive count (can dead-letter): Edit.
            "sqs_receive" | "sqs_send" | "sqs_delete" | "sqs_purge" | "sqs_redrive" => {
                (Feature::AwsSqs, Capability::Edit)
            }
            "athena_view" => (Feature::AwsAthena, Capability::View),
            "athena_query" => (Feature::AwsAthena, Capability::Edit),
            "eks_view" => (Feature::AwsEks, Capability::View),
            "eks_import" => (Feature::AwsEks, Capability::Edit),
            "rds_view" => (Feature::AwsRds, Capability::View),
            _ => continue,
        };
        let cap = if let Some(&(_, cached)) = cap_cache.iter().find(|(f, _)| *f == feature) {
            cached
        } else {
            let fetched = grants.capability_of(user, feature).await?;
            cap_cache.push((feature, fetched));
            fetched
        };
        if cap >= needed {
            operations.push((*op).to_string());
        }
    }
    let actor = AccessActor {
        real_user_id: user.id.clone(),
        effective_user_id: None,
    };
    otto_state::resource_access::ResourceAccessRepo::new(pool.clone())
        .initialize_owner_policy(
            ResourceKind::AwsAccount,
            id,
            &user.id,
            &operations,
            &operations,
            &actor,
        )
        .await?;
    Ok(())
}

/// Stop a download as soon as its grant is revoked, including an idle stream.
/// Dropping the inner body also drops the AWS child process guard.
pub fn guard_body(
    body: Body,
    pool: DbPool,
    user: User,
    id: Id,
    bucket: Option<String>,
    operation: &'static str,
) -> Body {
    // Rechecked at most once per second and on idle ticks
    // ([`otto_connections::stream_guard`], shared with the other crate).
    otto_connections::stream_guard::guard_body(body, move || {
        let (pool, user, id, bucket) = (pool.clone(), user.clone(), id.clone(), bucket.clone());
        async move {
            let Ok(current) = otto_state::UsersRepo::new(pool.clone()).get(&user.id).await else {
                return false;
            };
            if !matches!(GrantsRepo::new(pool.clone()).capability_of(&current, Feature::AwsS3).await, Ok(cap) if cap >= Capability::View)
            {
                return false;
            }
            matches!(
                allowed(&pool, &current, &id, operation, bucket.as_deref()).await,
                Ok(true)
            )
        }
    })
}

/// Native credential attachment is host authority, not delegated resource configuration.
/// Root authority as exercised by this request: withheld from an agent
/// credential's writes (S11-303 — a kubeconfig/profile names the command the
/// daemon runs), see [`otto_core::auth::root_authority`].
pub fn require_setup_authority(user: &User) -> Result<()> {
    if otto_core::auth::root_authority(user) && !user.disabled {
        Ok(())
    } else if user.is_root && !user.disabled {
        Err(otto_core::auth::root_refusal())
    } else {
        Err(Error::Forbidden(
            "only root can attach or change native cloud credentials".into(),
        ))
    }
}

/// Writing S3 objects straight onto the daemon host filesystem (`$HOME` /
/// `/Volumes`) is host authority — matching SFTP's root-only host-path rule
/// (`otto-connections/src/transfers.rs`). Re-reads the live DB user row so a
/// revoked or disabled root session cannot slip past.
pub async fn require_host_download_root(pool: &DbPool, user: &User) -> Result<()> {
    let current = otto_state::UsersRepo::new(pool.clone())
        .get(&user.id)
        .await?;
    if otto_core::auth::root_authority(&current) && !current.disabled {
        Ok(())
    } else if current.is_root && !current.disabled {
        Err(otto_core::auth::root_refusal())
    } else {
        Err(Error::Forbidden(
            "only root can download S3 objects to the daemon host filesystem".into(),
        ))
    }
}

/// Legacy resources still require the original Admin feature tier to expose configuration.
pub async fn can_configure(pool: &DbPool, user: &User, id: &Id) -> Result<bool> {
    if !allowed(pool, user, id, "configure", None).await? {
        return Ok(false);
    }
    let policy = otto_state::resource_access::ResourceAccessRepo::new(pool.clone())
        .get_policy(ResourceKind::AwsAccount, id)
        .await?;
    Ok(policy.mode != otto_core::access::AccessMode::Legacy
        || GrantsRepo::new(pool.clone())
            .capability_of(user, Feature::Aws)
            .await?
            >= Capability::Admin)
}

/// A typed confirmation (EC2 stop/reboot `confirm_id`, SQS purge
/// `confirm_name`, a prod S3 delete's `confirm`) is a body field the client
/// asserts, so an agent session's own credential cannot give a person's
/// confirmation (S6-304 — the rule Athena's prod DDL guard applies). Called
/// once the confirm is known to be required and correct: only a person's
/// request, or a governed tool call a person approved (it replays as that
/// person), gets past it.
pub fn refuse_agent_confirm(what: &str) -> Result<()> {
    if otto_core::auth::request_is_agent() {
        return Err(Error::Forbidden(format!(
            "an agent session's credential cannot confirm {what} — a person signed in to Otto \
             must run it"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod agent_confirm_tests {
    use otto_core::auth::{with_request_credential, RequestCredential};

    use super::*;

    #[tokio::test]
    async fn only_a_person_confirms() {
        let agent = RequestCredential {
            agent: true,
            root_withheld: false,
        };
        let refused = with_request_credential(agent, async { refuse_agent_confirm("x") }).await;
        assert!(matches!(refused, Err(Error::Forbidden(_))), "{refused:?}");
        let person = RequestCredential::default();
        assert!(
            with_request_credential(person, async { refuse_agent_confirm("x") })
                .await
                .is_ok()
        );
    }

    #[tokio::test]
    async fn host_download_requires_active_human_root() {
        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("otto.db")).await.unwrap();
        let users = otto_state::UsersRepo::new(pool.clone());
        let root = users.create("root", "Root", "h", true).await.unwrap();
        let member = users.create("alice", "Alice", "h", false).await.unwrap();
        let disabled_root = users.create("droot", "DRoot", "h", true).await.unwrap();
        users
            .update(&disabled_root.id, None, None, Some(true))
            .await
            .unwrap();

        let person = RequestCredential::default();
        assert!(
            with_request_credential(person, require_host_download_root(&pool, &root))
                .await
                .is_ok()
        );
        assert!(matches!(
            with_request_credential(person, require_host_download_root(&pool, &member)).await,
            Err(Error::Forbidden(_))
        ));
        assert!(matches!(
            with_request_credential(person, require_host_download_root(&pool, &disabled_root))
                .await,
            Err(Error::Forbidden(_))
        ));
        let agent = RequestCredential {
            agent: true,
            root_withheld: true,
        };
        assert!(matches!(
            with_request_credential(agent, require_host_download_root(&pool, &root)).await,
            Err(Error::Forbidden(_))
        ));
    }

    #[tokio::test]
    async fn account_authorizer_evaluates_bucket_scopes_locally_with_policy_parity() {
        use otto_core::access::{AccessMode, AccessRule, RuleEffect, SubjectKind};

        let dir = tempfile::tempdir().unwrap();
        let pool = otto_state::open(&dir.path().join("otto.db")).await.unwrap();
        let users = otto_state::UsersRepo::new(pool.clone());
        let root = users.create("root", "Root", "h", true).await.unwrap();
        let alice = users.create("alice", "Alice", "h", false).await.unwrap();
        let grants = GrantsRepo::new(pool.clone());
        grants
            .set_grants(
                &alice.id,
                &[
                    (Feature::Aws, Capability::View),
                    (Feature::AwsS3, Capability::View),
                ],
            )
            .await
            .unwrap();

        let acct = otto_state::AwsAccountsRepo::new(pool.clone())
            .create(otto_state::NewAwsAccount {
                name: "dev-acct".into(),
                auth_mode: "profile".into(),
                profile: Some("default".into()),
                region: "us-east-1".into(),
                params: serde_json::json!({}),
                secret_ref: None,
                environment: otto_core::domain::Environment::Dev,
                created_by: Some(root.id.clone()),
            })
            .await
            .unwrap();
        let acct_id = acct.id;
        let actor = AccessActor {
            real_user_id: root.id.clone(),
            effective_user_id: None,
        };
        let repo = otto_state::resource_access::ResourceAccessRepo::new(pool.clone());
        repo.initialize_owner_policy(
            ResourceKind::AwsAccount,
            &acct_id,
            &root.id,
            &["discover".into(), "s3_list".into()],
            &["discover".into(), "s3_list".into()],
            &actor,
        )
        .await
        .unwrap();
        let mut policy = repo
            .get_policy(ResourceKind::AwsAccount, &acct_id)
            .await
            .unwrap();
        let expected_revision = policy.revision;
        policy.mode = AccessMode::Enforced;
        policy.rules.push(AccessRule {
            id: "allow-b1".into(),
            subject_kind: SubjectKind::User,
            subject_id: alice.id.clone(),
            effect: RuleEffect::Allow,
            operations: vec!["discover".into(), "s3_list".into()],
            grantable_operations: Vec::new(),
            children: Some(vec!["bucket:allowed-bucket".into()]),
            credential_connection_id: None,
            metadata: None,
        });
        repo.put_policy(&policy, expected_revision, &actor)
            .await
            .unwrap();

        let authz = AccountAuthorizer::load(&pool, &alice, &acct_id)
            .await
            .unwrap();
        assert!(authz.allowed("discover", None).unwrap());
        assert!(authz.allowed("s3_list", Some("allowed-bucket")).unwrap());
        assert!(!authz.allowed("s3_list", Some("other-bucket")).unwrap());
        assert_eq!(
            authz.allowed("s3_list", Some("allowed-bucket")).unwrap(),
            allowed(&pool, &alice, &acct_id, "s3_list", Some("allowed-bucket"))
                .await
                .unwrap()
        );
        assert_eq!(
            authz.allowed("s3_list", Some("other-bucket")).unwrap(),
            allowed(&pool, &alice, &acct_id, "s3_list", Some("other-bucket"))
                .await
                .unwrap()
        );
    }
}
