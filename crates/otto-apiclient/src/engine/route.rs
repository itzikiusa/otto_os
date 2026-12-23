//! How a request leaves this Mac: directly, through an SSH tunnel, or through a
//! Kubernetes cluster by port-forward.
//!
//! The request's own choice wins; without one the environment's route applies.
//! Whatever was chosen either carries the request or fails it: nothing here
//! falls back to sending directly.

use otto_core::k8s_route::{is_sensitive_path, ForwardTarget, RouteUse};

use super::pinned_proxy::PinnedProxy;
use super::*;

const BOTH: &str = "a request goes through an SSH tunnel or a Kubernetes cluster, not both";

/// Settle the route of `req` from its own choice and the environment's. After
/// this `req.k8s_route` is the route it takes.
pub fn choose_route(
    req: &mut ExecuteApiReq,
    environment: Option<&ForwardTarget>,
) -> EngineResult<()> {
    if req.k8s_route.is_some() && req.ssh_connection_id.is_some() {
        return Err(EngineError::Invalid(BOTH.into()));
    }
    if req.k8s_route.is_none() && req.ssh_connection_id.is_none() && !req.send_direct {
        req.k8s_route = environment.cloned();
    }
    Ok(())
}

/// An opened way out. Keep it alive until the response (or the stream) ended.
pub enum Route {
    Direct,
    Ssh(LeasedSocksProxy),
    Cluster(ClusterRoute),
}

/// An open port-forward and, for HTTP, the local endpoint that leads to it.
pub struct ClusterRoute {
    open: Arc<OpenRoute>,
    pin: Option<PinnedProxy>,
}

impl ClusterRoute {
    /// A route for a socket the caller connects itself.
    pub(crate) fn socket(open: OpenRoute) -> Self {
        Self {
            open: Arc::new(open),
            pin: None,
        }
    }
}

/// The way out as the send itself sees it.
#[derive(Clone, Copy, Default)]
pub struct Via<'a> {
    proxy: Option<&'a str>,
    cluster: Option<&'a OpenRoute>,
}

impl<'a> Via<'a> {
    /// Through this SOCKS5 URL (an SSH tunnel), or directly.
    pub fn proxy(proxy: Option<&'a str>) -> Self {
        Self {
            proxy,
            cluster: None,
        }
    }

    pub(crate) fn is_direct(&self) -> bool {
        self.proxy.is_none() && self.cluster.is_none()
    }

    pub(crate) fn proxy_url(&self) -> Option<&'a str> {
        self.proxy
    }

    pub(crate) fn cluster(&self) -> Option<&'a OpenRoute> {
        self.cluster
    }

    /// The cookie jar of a send. A cluster has its own: two clusters serve
    /// the same internal host names, and a login of one is nothing to show the
    /// other.
    pub(crate) fn jar(&self, scope: &Id) -> Id {
        match self.cluster {
            Some(route) => cluster_jar_scope(scope, &route.target.cluster_id),
            None => scope.clone(),
        }
    }

    /// The trace line saying how the request left.
    pub(crate) fn trace(&self) -> Option<otto_core::api::TraceStep> {
        if let Some(route) = self.cluster {
            let detail = format!("port-forward to {}", route.label());
            return Some(trace_step("Kubernetes", &detail, None, "info"));
        }
        self.proxy
            .map(|_| trace_step("SSH tunnel", "routed via SOCKS5 over SSH", None, "info"))
    }

    /// A failed send, with kubectl's reason when the forward broke under it.
    pub(crate) async fn explain(&self, error: String) -> String {
        match self.cluster {
            Some(route) => match route.failure().await {
                Some(cause) => format!("{cause} ({error})"),
                None => error,
            },
            None => error,
        }
    }
}

impl Route {
    pub fn via(&self) -> Via<'_> {
        match self {
            Route::Direct => Via::default(),
            Route::Ssh(proxy) => Via::proxy(Some(proxy.url())),
            Route::Cluster(route) => Via {
                proxy: route.pin.as_ref().map(PinnedProxy::url),
                cluster: Some(route.open.as_ref()),
            },
        }
    }

    /// The open cluster route, if that is what this is.
    pub(crate) fn cluster(&self) -> Option<&OpenRoute> {
        match self {
            Route::Cluster(route) => Some(route.open.as_ref()),
            _ => None,
        }
    }

    /// Where a socket the caller opens itself (WebSocket, gRPC) has to
    /// connect instead of the URL's address.
    pub fn cluster_addr(&self) -> Option<std::net::SocketAddr> {
        self.cluster().map(|route| route.addr)
    }

    /// [`Via::explain`] for a caller that sent the request itself.
    pub async fn explain(&self, error: String) -> String {
        self.via().explain(error).await
    }

    /// Note in a history snapshot which cluster carried the request; its
    /// `k8s_route` alone names the cluster only by id.
    pub fn record(&self, snapshot: &mut Value) {
        if let (Some(route), Some(snapshot)) = (self.cluster(), snapshot.as_object_mut()) {
            snapshot.insert("sent_through".into(), json!(route.label()));
        }
    }
}

/// Open the route `req` takes (see [`choose_route`]). `person`: a person's own
/// credential sends it, so `req.confirm_target` counts. The errors of an SSH
/// tunnel are the text they always were; a cluster's keep their kind (403, 409
/// `needs_confirm=k8s_prod`, …).
pub async fn open_route(
    ctx: &dyn ApiClientCtx,
    req: &ExecuteApiReq,
    vars: &serde_json::Map<String, Value>,
    actor: &Id,
    person: bool,
) -> EngineResult<Route> {
    let Some(target) = &req.k8s_route else {
        return resolve_socks_proxy_leased(ctx, req.ssh_connection_id.as_ref(), actor)
            .await
            .map(|proxy| proxy.map_or(Route::Direct, Route::Ssh))
            .map_err(EngineError::Upstream);
    };
    let url = substitute(&req.url, vars);
    // Refused before the cluster is touched. The host is only a name from here
    // on, but a request for a metadata host stays a request for one.
    otto_netguard::precheck_url_tunnelled(&url).map_err(EngineError::Upstream)?;
    let url =
        reqwest::Url::parse(&url).map_err(|e| EngineError::Invalid(format!("invalid url: {e}")))?;
    let (Some(host), Some(port)) = (url.host_str(), url.port_or_known_default()) else {
        return Err(EngineError::Invalid("the url needs a host".into()));
    };
    let socket = matches!(url.scheme(), "ws" | "wss");
    let method = req.method.to_ascii_uppercase();
    let (allowed, verb) = if socket {
        (RouteUse::Change, "WebSocket")
    } else {
        (RouteUse::of_http(&method, url.path()), method.as_str())
    };
    let what = format!("{verb} {}", url.path());
    let ask = RouteAsk {
        target,
        allowed,
        what: &what,
        person,
        confirm: req.confirm_target.as_deref(),
    };
    let open = ctx.open_k8s_route(ask, actor).await?;
    if socket {
        return Ok(Route::Cluster(ClusterRoute::socket(open)));
    }
    let open = Arc::new(open);
    let pin = PinnedProxy::start(open.clone(), host.to_string(), port)
        .await
        .map_err(|e| EngineError::Upstream(format!("couldn't open a local port: {e}")))?;
    Ok(Route::Cluster(ClusterRoute {
        open,
        pin: Some(pin),
    }))
}

/// [`open_route`] for a gRPC call to `method` (`/package.Service/Method`),
/// whose settled probe is `req`. A call may change anything, so it counts as a
/// change; `None` only asks the server which services it has. There is no SSH
/// tunnel for gRPC.
pub async fn open_grpc_route(
    ctx: &dyn ApiClientCtx,
    req: &ExecuteApiReq,
    method: Option<&str>,
    actor: &Id,
    person: bool,
) -> EngineResult<Route> {
    let Some(target) = &req.k8s_route else {
        return Ok(Route::Direct);
    };
    otto_netguard::precheck_url_tunnelled(&req.url).map_err(EngineError::Invalid)?;
    let what = format!("gRPC {}", method.unwrap_or("reflection"));
    let ask = RouteAsk {
        target,
        allowed: method.map_or(RouteUse::Read, |_| RouteUse::Change),
        what: &what,
        person,
        confirm: req.confirm_target.as_deref(),
    };
    let open = ctx.open_k8s_route(ask, actor).await?;
    Ok(Route::Cluster(ClusterRoute::socket(open)))
}

/// The route a request that is being saved asks for, tidied, or why it can't
/// have it.
pub fn saved_route(
    route: Option<ForwardTarget>,
    ssh_connection_id: Option<&Id>,
) -> EngineResult<Option<ForwardTarget>> {
    if route.is_some() && ssh_connection_id.is_some() {
        return Err(EngineError::Invalid(BOTH.into()));
    }
    Ok(route.map(|route| route.validated()).transpose()?)
}

/// The cluster route a saved request takes with `environment`, if any. A
/// message has its connection's own.
pub fn saved_request_route(
    request: &ApiRequest,
    environment: Option<&ApiEnvironment>,
) -> Option<ForwardTarget> {
    if is_message(request) {
        return None;
    }
    let mut exec = request_to_execute(request);
    if let Some(extras) = &request.extras {
        apply_extras_settings(extras, &mut exec);
    }
    choose_route(
        &mut exec,
        environment.and_then(|env| env.k8s_route.as_ref()),
    )
    .ok()?;
    exec.k8s_route
}

/// Every cluster route the governed API tools would open: `api_execute` of one
/// saved request, `api_run_automation` of all its steps, both with the named
/// or the active environment.
pub async fn governed_routes(
    repo: &ApiClientRepo,
    wid: &Id,
    tool: &str,
    args: &Value,
) -> Vec<ForwardTarget> {
    let arg = |key: &str| args.get(key).and_then(Value::as_str).map(str::to_string);
    let ids: Vec<Id> = match tool {
        "api_execute" => arg("request_id").into_iter().collect(),
        "api_run_automation" => {
            let Some(id) = arg("automation_id") else {
                return Vec::new();
            };
            let Ok(automation) = repo.get_automation(&id).await else {
                return Vec::new();
            };
            let steps = automation.steps.as_array().into_iter().flatten();
            steps
                .filter_map(|s| s.get("request_id")?.as_str().map(str::to_string))
                .collect()
        }
        _ => return Vec::new(),
    };
    let environment = match arg("environment_id") {
        Some(id) => repo.get_environment(&id).await.ok(),
        None => repo.active_environment(wid).await.ok().flatten(),
    }
    .filter(|env| repo.reaches(&env.workspace_id, wid));
    let mut routes = std::collections::BTreeSet::new();
    for id in ids.iter().collect::<std::collections::BTreeSet<_>>() {
        if let Ok(request) = repo.get_request(id).await {
            routes.extend(saved_request_route(&request, environment.as_ref()));
        }
    }
    routes.into_iter().collect()
}

/// `route` with its cluster's name, for an approval card.
pub(crate) async fn named_route(repo: &ApiClientRepo, route: &ForwardTarget) -> String {
    let clusters = otto_state::K8sClustersRepo::new(repo.pool().clone());
    match clusters.get(&route.cluster_id).await {
        Ok(cluster) => format!("{} · {}", cluster.name, route.label()),
        Err(_) => route.label(),
    }
}

/// Whether an `open_route` error is a question or a refusal: nothing was sent,
/// so it is answered as it is and leaves no history entry.
pub(crate) fn is_route_refusal(error: &EngineError) -> bool {
    use otto_core::Error as E;
    matches!(
        error,
        EngineError::Conflict(_) | EngineError::Core(E::Conflict(_) | E::Forbidden(_))
    )
}

/// A refusal of a saved run, which has no `confirm_target` to re-send with: a
/// production question says where the request can be confirmed instead.
pub(crate) fn saved_run_refusal(error: EngineError) -> EngineError {
    use otto_core::k8s_route::NEEDS_CONFIRM;
    match error {
        EngineError::Conflict(text) | EngineError::Core(otto_core::Error::Conflict(text))
            if text.starts_with(NEEDS_CONFIRM) =>
        {
            let asked = text.split("; re-send with").next().unwrap_or(&text);
            EngineError::Conflict(format!(
                "{asked}; a saved run can't confirm that. Send the request from the API page"
            ))
        }
        other => other,
    }
}

/// The text of an `open_route` error for a 502 and the history entry.
pub(crate) fn route_error_text(error: EngineError) -> String {
    match error {
        EngineError::Upstream(text) | EngineError::Core(otto_core::Error::Upstream(text)) => text,
        other => other.to_string(),
    }
}

/// The redirects a cluster route follows: the same scheme, host and port, for
/// the forward leads nowhere else. A route opened for reading does not follow
/// into a path that hands out secrets either. Any other hop comes back as the
/// 3xx itself, with a trace note ([`cluster_redirect_note`]).
pub(crate) fn cluster_redirect_policy(allowed: RouteUse) -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() > otto_netguard::MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let follows = attempt
            .previous()
            .first()
            .is_some_and(|first| cluster_hop(first, attempt.url(), allowed));
        if follows {
            attempt.follow()
        } else {
            attempt.stop()
        }
    })
}

fn cluster_hop(from: &reqwest::Url, to: &reqwest::Url, allowed: RouteUse) -> bool {
    same_origin(from, to) && (allowed == RouteUse::Change || !is_sensitive_path(to.path()))
}

fn same_origin(from: &reqwest::Url, to: &reqwest::Url) -> bool {
    from.scheme() == to.scheme()
        && from.port_or_known_default() == to.port_or_known_default()
        && from
            .host_str()
            .zip(to.host_str())
            .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// Why a redirect of a cluster request came back unfollowed.
pub(crate) fn cluster_redirect_note(
    status: reqwest::StatusCode,
    current: &reqwest::Url,
    location: Option<&str>,
    route: &OpenRoute,
) -> Option<String> {
    if !status.is_redirection() {
        return None;
    }
    let next = current.join(location?).ok()?;
    let to = next.origin().ascii_serialization();
    if !same_origin(current, &next) {
        return Some(format!(
            "redirect to {to} not followed: this request goes through {} and the port-forward leads only there",
            route.label()
        ));
    }
    (!cluster_hop(current, &next, route.allowed)).then(|| {
        "redirect not followed: that path hands out secrets, which needs the cluster's exec permission; send to it directly"
            .to_string()
    })
}
