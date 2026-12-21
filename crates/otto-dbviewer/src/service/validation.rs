//! Pre-activation native readiness checks. Runtime repeats the checks; this is
//! setup feedback, not a cached assertion of future privileges.
use super::*;
use otto_core::access::{AccessMode, AccessPolicy, RuleEffect, SubjectKind};

impl DbViewerService {
    pub async fn validate_access_policy(
        &self,
        candidate: &AccessPolicy,
        actor_user_id: &Id,
    ) -> Result<()> {
        self.review_access_policy(candidate, actor_user_id)
            .await
            .map(|_| ())
    }

    /// Report only the scope actually observed by this validation. A profile
    /// skipped by the owner exemption contributes no proof.
    pub async fn review_access_policy(
        &self,
        candidate: &AccessPolicy,
        actor_user_id: &Id,
    ) -> Result<Vec<Value>> {
        if candidate.mode != AccessMode::Enforced {
            return Ok(Vec::new());
        }
        otto_core::access::validate_policy(candidate)?;
        let actor = otto_state::UsersRepo::new(self.connections.pool())
            .get(actor_user_id)
            .await?;
        if !actor.is_root || actor.disabled {
            return Err(Error::Forbidden(
                "root must verify native credential setup before enforcing connection access"
                    .into(),
            ));
        }
        let logical = self.connections.get(&candidate.resource_id).await?;
        let Some(engine) = Engine::from_kind(logical.kind) else {
            return Ok(Vec::new()); // SSH operation gates do not offer arbitrary DB scripts.
        };
        let repo = otto_state::resource_access::ResourceAccessRepo::new(self.connections.pool());
        let checker = otto_rbac::resource_access::ResourceAccess::new(self.connections.pool());
        let mut checked = std::collections::HashSet::new();
        let mut grants_cache: std::collections::HashMap<
            Id,
            Vec<crate::native_access::NativeGrant>,
        > = std::collections::HashMap::new();
        for rule in &candidate.rules {
            if rule.effect != RuleEffect::Allow
                || !rule.active_at(chrono::Utc::now())
                || !rule.operations.iter().any(|op| {
                    matches!(
                        op.as_str(),
                        "db_query" | "db_data" | "db_schema" | "change_execute"
                    )
                })
            {
                continue;
            }
            let subjects = match rule.subject_kind {
                SubjectKind::User => vec![rule.subject_id.clone()],
                SubjectKind::Group => repo.group_members(&rule.subject_id).await?,
            };
            let source = rule
                .credential_connection_id
                .as_ref()
                .unwrap_or(&logical.id);
            let profile = self.connections.get(source).await?;
            let mut left = logical.params.clone();
            let mut right = profile.params.clone();
            for params in [&mut left, &mut right] {
                if let Some(map) = params.as_object_mut() {
                    for key in ["user", "username", "password"] {
                        map.remove(key);
                    }
                }
            }
            if profile.kind != logical.kind || left != right {
                return Err(crate::native_access::setup_error(
                    "credential profile differs from the logical endpoint, database, TLS or SSH configuration",
                ));
            }
            for subject in subjects {
                if !checked.insert((subject.clone(), source.clone())) {
                    continue;
                }
                let user = otto_state::UsersRepo::new(self.connections.pool())
                    .get(&subject)
                    .await?;
                if user.is_root || user.disabled {
                    continue;
                }
                // The owner on this connection's own account is ordinary
                // privileged execution, the same exemption as runtime. An
                // alternate profile (`source` other than the logical id) and
                // every non-owner still take the native ceiling below.
                if user.id == logical.created_by && source == &logical.id {
                    continue;
                }
                if !matches!(engine, Engine::Mysql | Engine::Postgres) {
                    return Err(crate::native_access::setup_error(
                        "restricted script execution is unsupported for this engine",
                    ));
                }
                if !grants_cache.contains_key(source) {
                    let resolved = self
                        .resolve(source, actor_user_id, None, "configure")
                        .await?;
                    let grants = resolved.driver.native_grants(&resolved.config).await?;
                    grants_cache.insert(source.clone(), grants);
                }
                for grant in &grants_cache[source] {
                    let resource = crate::access::target(&logical.id, Some(&grant.child));
                    let permission = checker
                        .preview(&user, candidate, &resource, grant.operation)
                        .await?;
                    let profiles: std::collections::HashSet<_> = candidate
                        .rules
                        .iter()
                        .filter(|r| {
                            r.effect == RuleEffect::Allow
                                && permission.matched_rule_ids.contains(&r.id)
                        })
                        .map(|r| r.credential_connection_id.as_ref().unwrap_or(&logical.id))
                        .collect();
                    if profiles.len() > 1 {
                        return Err(crate::native_access::setup_error(
                            "candidate rules select conflicting credential profiles",
                        ));
                    }
                    if !permission.allowed {
                        let change = checker
                            .preview(&user, candidate, &resource, "change_execute")
                            .await?;
                        if permission.reason == "explicit_deny" || !change.allowed {
                            return Err(crate::native_access::setup_error(
                                "native credential privileges exceed a candidate user's effective scope",
                            ));
                        }
                    }
                }
            }
        }
        Ok(coverage(candidate, &grants_cache))
    }
}

fn coverage(
    candidate: &AccessPolicy,
    grants_cache: &std::collections::HashMap<Id, Vec<crate::native_access::NativeGrant>>,
) -> Vec<Value> {
    let mut proof = vec![];
    for rule in &candidate.rules {
        if rule.effect != RuleEffect::Allow || !rule.active_at(chrono::Utc::now()) {
            continue;
        }
        let profile = rule
            .credential_connection_id
            .as_ref()
            .unwrap_or(&candidate.resource_id);
        let Some(grants) = grants_cache.get(profile) else {
            continue;
        };
        for op in rule.operations.iter().filter(|op| {
            matches!(
                op.as_str(),
                "db_query" | "db_browse" | "db_data" | "db_schema"
            )
        }) {
            let proven = grants
                .iter()
                .filter(|grant| {
                    grant.operation == op.as_str()
                        && rule
                            .children
                            .as_ref()
                            .is_none_or(|children| children.contains(&grant.child))
                })
                .map(|grant| &grant.child)
                .collect::<std::collections::BTreeSet<_>>();
            proof.push(
                serde_json::json!({"rule_id":rule.id,"operation":op,"covered":proven.len(),
                    "requested":rule.children.as_ref().map(Vec::len)}),
            );
        }
    }
    proof
}

#[cfg(test)]
mod tests {
    use super::*;
    use otto_core::access::{AccessRule, ResourceKind};

    #[test]
    fn proof_compares_selected_profile_to_each_requested_operation() {
        let mut rule = AccessRule {
            id: "limited".into(),
            subject_kind: SubjectKind::User,
            subject_id: "reader".into(),
            effect: RuleEffect::Allow,
            operations: vec!["db_query".into(), "db_data".into()],
            children: Some(vec!["orders".into(), "ledger".into()]),
            grantable_operations: vec![],
            credential_connection_id: Some("alternate".into()),
            metadata: None,
        };
        let mut policy = AccessPolicy {
            kind: ResourceKind::Connection,
            resource_id: "main".into(),
            mode: AccessMode::Enforced,
            revision: 1,
            rules: vec![rule.clone()],
        };
        let grants =
            crate::native_access::mysql_grants(&["GRANT SELECT ON `orders`.* TO `u`@`%`".into()])
                .unwrap();
        let cache = std::collections::HashMap::from([("alternate".to_string(), grants)]);
        let report = coverage(&policy, &cache);
        assert_eq!(report[0]["operation"], "db_query");
        assert_eq!(report[0]["covered"], 1);
        assert_eq!(report[0]["requested"], 2);
        assert_eq!(report[1]["operation"], "db_data");
        assert_eq!(report[1]["covered"], 0);
        rule.credential_connection_id = None;
        policy.rules = vec![rule];
        assert!(
            coverage(&policy, &cache).is_empty(),
            "an uninspected profile has no proof"
        );
    }
}
