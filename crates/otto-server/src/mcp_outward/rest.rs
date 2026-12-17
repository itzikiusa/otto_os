//! Only routes with an explicit, non-administrative feature policy can
//! enter the catalog. Execution still runs the actual route's native RBAC.
use crate::policy::{policy_for, route_class, PolicyDecision, RouteClass};
use axum::http::Method;
use otto_core::domain::{Capability, Feature};
use otto_mcp::code_mode::rest::RestCatalog;
use std::sync::LazyLock;

pub static REST: LazyLock<RestCatalog> = LazyLock::new(|| {
    RestCatalog::new(|method, path| {
        if matches!(
            route_class(method, path),
            Some(RouteClass::Admin | RouteClass::Secret)
        ) {
            return false;
        }
        let PolicyDecision::Require(feature, cap) = policy_for(method, path) else {
            return false;
        };
        if cap == Capability::Admin
            || (method == Method::GET && cap != Capability::View)
            || matches!(
                feature,
                Feature::Mcp
                    | Feature::Users
                    | Feature::Settings
                    | Feature::Agents
                    | Feature::ScheduledTasks
                    | Feature::SelfImprovement
            )
        {
            return false;
        }
        true
    })
});

#[test]
fn rest_catalog_excludes_management_and_authentication() {
    assert!(REST.spec("rest_get_design_projects").is_some());
    for (name, method, path) in REST.operations() {
        assert!(!matches!(
            route_class(method, path),
            Some(RouteClass::Admin | RouteClass::Secret)
        ));
        assert!(!["/mcp/", "/auth/", "/ws/"]
            .iter()
            .any(|prefix| path.starts_with(prefix)));
        assert!(REST.approval(name).is_some());
        assert_eq!(super::tool_is_mutating(name), method != Method::GET);
        assert!(REST.spec(name).is_some());
    }
}
