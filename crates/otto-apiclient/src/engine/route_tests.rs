//! Requests through a Kubernetes route: what is chosen, where the bytes go,
//! what the far side sees, and what is refused. The forward itself is a plain
//! listener here; `otto-k8s` tests the kubectl half.

use std::net::SocketAddr;

use super::*;
use otto_core::k8s_route::{ForwardKind, ForwardTarget, RouteFailure, RouteUse};
use otto_core::Error;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

struct NoSecrets;
impl SecretStore for NoSecrets {
    fn put(&self, _: &str, _: &str) -> otto_core::Result<()> {
        Ok(())
    }
    fn get(&self, _: &str) -> otto_core::Result<Option<String>> {
        Ok(None)
    }
    fn delete(&self, _: &str) -> otto_core::Result<()> {
        Ok(())
    }
}

/// What the cluster side was asked for: use, line for the audit, person.
type Asked = (RouteUse, String, bool);

#[derive(Clone)]
struct ClusterCtx {
    repo: ApiClientRepo,
    secrets: Arc<dyn SecretStore>,
    /// The forwarded port.
    pod: SocketAddr,
    failure: RouteFailure,
    asked: Arc<StdMutex<Vec<Asked>>>,
}

#[async_trait::async_trait]
impl ApiClientCtx for ClusterCtx {
    fn clone_arc(&self) -> Arc<dyn ApiClientCtx> {
        Arc::new(self.clone())
    }
    fn repo(&self) -> ApiClientRepo {
        self.repo.clone()
    }
    fn secrets(&self) -> &Arc<dyn SecretStore> {
        &self.secrets
    }
    async fn workspace_settings(&self, _: &Id) -> Option<Value> {
        None
    }
    async fn require_editor(&self, _: &User, _: &Id) -> otto_core::Result<()> {
        Ok(())
    }
    async fn tunnel_connection(&self, _: &Id, _: &Id) -> Result<Connection, String> {
        Err("no tunnels here".into())
    }
    async fn open_k8s_route(&self, ask: RouteAsk<'_>, _: &Id) -> otto_core::Result<OpenRoute> {
        let asked = (ask.allowed, ask.what.to_string(), ask.person);
        self.asked.lock().unwrap().push(asked);
        if ask.target.namespace == "live" && ask.allowed == RouteUse::Change {
            return Err(Error::Conflict("needs_confirm=k8s_prod: type it".into()));
        }
        Ok(OpenRoute::new(
            self.pod,
            "staging".into(),
            ask.target.clone(),
            ask.allowed,
            self.failure.clone(),
            Box::new(()),
        ))
    }
    fn broadcast(&self, _: Event) {}
    fn park_body(&self, _: &Id, _: &Id, _: Option<String>, _: Vec<u8>) -> Id {
        String::new()
    }
}

async fn ctx(pod: SocketAddr) -> ClusterCtx {
    let pool = sqlx::sqlite::SqlitePoolOptions::new()
        .max_connections(1)
        .connect_with(
            sqlx::sqlite::SqliteConnectOptions::new()
                .in_memory(true)
                .foreign_keys(false),
        )
        .await
        .unwrap();
    otto_state::migrator().run(&pool).await.unwrap();
    ClusterCtx {
        repo: ApiClientRepo::new(pool),
        secrets: Arc::new(NoSecrets),
        pod,
        failure: RouteFailure::default(),
        asked: Default::default(),
    }
}

/// A pod: answers each request with what `answer` makes of its head, and keeps
/// the heads.
async fn pod(
    answer: impl Fn(&str) -> String + Send + Sync + 'static,
) -> (SocketAddr, Arc<StdMutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let heads: Arc<StdMutex<Vec<String>>> = Default::default();
    let seen = heads.clone();
    tokio::spawn(async move {
        while let Ok((mut socket, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let n = socket.read(&mut buf).await.unwrap_or(0);
            let head = String::from_utf8_lossy(&buf[..n]).into_owned();
            let reply = answer(&head);
            seen.lock().unwrap().push(head);
            let _ = socket.write_all(reply.as_bytes()).await;
            let _ = socket.shutdown().await;
        }
    });
    (addr, heads)
}

fn ok(_: &str) -> String {
    "HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok".into()
}

fn redirect(to: &str) -> String {
    format!(
        "HTTP/1.1 302 Found\r\nlocation: {to}\r\ncontent-length: 0\r\nconnection: close\r\n\r\n"
    )
}

fn target(name: &str) -> ForwardTarget {
    ForwardTarget {
        cluster_id: "c1".into(),
        namespace: "shop".into(),
        kind: ForwardKind::Service,
        name: name.into(),
        port: 8080,
    }
}

fn request(method: &str, url: &str) -> ExecuteApiReq {
    serde_json::from_value(json!({
        "method": method, "url": url, "k8s_route": target("orders"),
        "auth": {"type": "none"}, "body_mode": "none",
    }))
    .unwrap()
}

async fn send(ctx: &ClusterCtx, req: &ExecuteApiReq) -> Result<ApiResponse, String> {
    let vars = serde_json::Map::new();
    let route = open_route(ctx, req, &vars, &"u".into(), true)
        .await
        .map_err(|e| e.to_string())?;
    let scope = otto_core::new_id();
    let capture = BodyCapture::Full;
    build_and_send_captured(&scope, req, &vars, route.via(), false, false, capture)
        .await
        .map(|(resp, _)| resp)
}

fn trace_of(resp: &ApiResponse, label: &str) -> Option<String> {
    let step = resp.trace.iter().find(|step| step.label == label)?;
    Some(step.detail.clone())
}

#[test]
fn the_requests_own_choice_wins_over_the_environments() {
    let environment = target("from-environment");
    let settled = |change: fn(&mut ExecuteApiReq)| {
        let mut req = request("GET", "http://orders.shop.svc/");
        req.k8s_route = None;
        change(&mut req);
        choose_route(&mut req, Some(&environment)).map(|()| req.k8s_route.map(|t| t.name))
    };
    assert_eq!(
        settled(|_| {}).unwrap().as_deref(),
        Some("from-environment")
    );
    assert_eq!(
        settled(|r| r.k8s_route = Some(target("own")))
            .unwrap()
            .as_deref(),
        Some("own")
    );
    assert_eq!(settled(|r| r.send_direct = true).unwrap(), None);
    assert_eq!(
        settled(|r| r.ssh_connection_id = Some("bastion".into())).unwrap(),
        None
    );
    let both = settled(|r| {
        r.ssh_connection_id = Some("bastion".into());
        r.k8s_route = Some(target("own"));
    });
    assert!(matches!(both, Err(EngineError::Invalid(_))));
}

#[test]
fn a_saved_route_is_checked_and_never_beside_a_tunnel() {
    let bastion: Id = "bastion".into();
    assert!(saved_route(Some(target("orders")), Some(&bastion)).is_err());
    assert!(saved_route(None, Some(&bastion)).unwrap().is_none());
    assert!(saved_route(Some(target("--all")), None).is_err());
    let tidy = saved_route(Some(target(" orders ")), None)
        .unwrap()
        .unwrap();
    assert_eq!(tidy.name, "orders");
}

/// The URL stays as typed: its host reaches the pod in the Host header though
/// no DNS knows it, and only the forwarded port is connected to.
#[tokio::test]
async fn the_pod_sees_the_host_of_the_url() {
    let (addr, heads) = pod(ok).await;
    let ctx = ctx(addr).await;
    let url = "http://orders.shop.svc.cluster.local:8080/orders?state=open";
    let resp = send(&ctx, &request("GET", url)).await.unwrap();
    assert_eq!(resp.status, 200);
    let head = heads.lock().unwrap()[0].to_ascii_lowercase();
    assert!(head.starts_with("get /orders?state=open "), "{head}");
    assert!(
        head.contains("host: orders.shop.svc.cluster.local:8080"),
        "{head}"
    );
    assert_eq!(
        trace_of(&resp, "Kubernetes").as_deref(),
        Some("port-forward to staging · service/orders:8080 in shop")
    );
    assert!(trace_of(&resp, "SSH tunnel").is_none());
    // The audit line carries the path, never the query.
    let asked = ctx.asked.lock().unwrap().clone();
    assert_eq!(asked, [(RouteUse::Read, "GET /orders".to_string(), true)]);
}

#[tokio::test]
async fn a_changing_request_asks_for_more_and_a_refusal_keeps_its_kind() {
    let (addr, heads) = pod(ok).await;
    let ctx = ctx(addr).await;
    let vars = serde_json::Map::new();
    let mut req = request("POST", "http://orders.shop.svc/orders");
    req.k8s_route.as_mut().unwrap().namespace = "live".into();
    let refused = open_route(&ctx, &req, &vars, &"u".into(), true).await;
    let refused = refused.err().unwrap();
    assert!(is_route_refusal(&refused));
    assert!(refused.to_string().contains("needs_confirm=k8s_prod"));
    let socket = request("GET", "ws://orders.shop.svc/feed");
    let route = open_route(&ctx, &socket, &vars, &"u".into(), true)
        .await
        .unwrap();
    assert_eq!(route.cluster_addr(), Some(addr));
    let uses: Vec<RouteUse> = ctx.asked.lock().unwrap().iter().map(|a| a.0).collect();
    assert_eq!(uses, [RouteUse::Change, RouteUse::Change]);
    assert!(heads.lock().unwrap().is_empty(), "nothing was sent");
}

/// A saved run has nothing to confirm with, so its answer must not ask for it.
#[test]
fn a_saved_run_says_where_a_production_change_can_be_confirmed() {
    let question = "needs_confirm=k8s_prod: POST /orders goes to service/orders:8080 in shop on the production cluster live; re-send with confirm_target \"orders\"";
    let told = saved_run_refusal(EngineError::Core(Error::Conflict(question.into())));
    let EngineError::Conflict(text) = told else {
        panic!("still a 409");
    };
    assert!(
        text.starts_with("needs_confirm=k8s_prod: POST /orders"),
        "{text}"
    );
    assert!(text.contains("the production cluster live"), "{text}");
    assert!(
        text.ends_with("Send the request from the API page"),
        "{text}"
    );
    assert!(!text.contains("confirm_target"), "{text}");
    let denied = saved_run_refusal(EngineError::Core(Error::Forbidden("no access".into())));
    assert!(matches!(denied, EngineError::Core(Error::Forbidden(_))));
}

#[tokio::test]
async fn a_metadata_host_stays_refused_through_a_cluster() {
    let (addr, heads) = pod(ok).await;
    let ctx = ctx(addr).await;
    for url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://metadata.google.internal/",
    ] {
        assert!(send(&ctx, &request("GET", url)).await.is_err(), "{url}");
    }
    assert!(
        ctx.asked.lock().unwrap().is_empty(),
        "no forward was opened"
    );
    assert!(heads.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_redirect_stays_in_the_route_or_is_not_followed() {
    // Same origin: followed, through the same forward.
    let (addr, heads) = pod(|head| {
        if head.starts_with("GET /old") {
            redirect("/new")
        } else {
            ok(head)
        }
    })
    .await;
    let resp = send(
        &ctx(addr).await,
        &request("GET", "http://orders.shop.svc/old"),
    )
    .await
    .unwrap();
    assert_eq!(resp.status, 200);
    assert_eq!(heads.lock().unwrap().len(), 2);

    // Another host, even one this Mac could reach: the 3xx itself, explained.
    let (elsewhere, reached) = pod(ok).await;
    let (addr, _) = pod(move |_| redirect(&format!("http://{elsewhere}/"))).await;
    let resp = send(&ctx(addr).await, &request("GET", "http://orders.shop.svc/"))
        .await
        .unwrap();
    assert_eq!(resp.status, 302);
    assert!(reached.lock().unwrap().is_empty());
    let note = trace_of(&resp, "Redirect not followed").unwrap();
    assert!(note.contains("the port-forward leads only there"), "{note}");

    // A route opened for reading is not led to a path that hands out secrets.
    let (addr, heads) = pod(|_| redirect("/actuator/env")).await;
    let resp = send(&ctx(addr).await, &request("GET", "http://orders.shop.svc/"))
        .await
        .unwrap();
    assert_eq!(resp.status, 302);
    assert_eq!(heads.lock().unwrap().len(), 1);
}

/// kubectl's reason comes before the client's "connection closed".
#[tokio::test]
async fn a_broken_forward_names_its_cause() {
    let (addr, _) = pod(|_| String::new()).await;
    let ctx = ctx(addr).await;
    ctx.failure.set("nothing listens on port 81");
    let error = send(&ctx, &request("GET", "http://orders.shop.svc/"))
        .await
        .unwrap_err();
    assert!(error.starts_with("nothing listens on port 81 ("), "{error}");
}

/// Nothing but the URL's own host and port gets through the local endpoint.
#[tokio::test]
async fn the_pinned_endpoint_leads_to_one_place() {
    let (addr, heads) = pod(ok).await;
    let ctx = ctx(addr).await;
    let req = request("GET", "http://orders.shop.svc:8080/");
    let route = open_route(&ctx, &req, &serde_json::Map::new(), &"u".into(), true)
        .await
        .unwrap();
    let endpoint = route.via().proxy_url().unwrap().to_string();
    let through = reqwest::Client::builder()
        .proxy(reqwest::Proxy::all(&endpoint).unwrap())
        .build()
        .unwrap();
    let get = |url: String| through.get(url).send();
    assert!(get("http://orders.shop.svc:8080/".into()).await.is_ok());
    assert!(get("http://orders.shop.svc:9090/".into()).await.is_err());
    assert!(get("http://carts.shop.svc:8080/".into()).await.is_err());
    assert!(get(format!("http://{addr}/")).await.is_err());
    assert_eq!(heads.lock().unwrap().len(), 1);
}

#[test]
fn each_cluster_has_its_own_cookies_and_clearing_reaches_all() {
    let scope: Id = format!("jar-{}", otto_core::new_id());
    let open = |cluster: &str| {
        let mut target = target("orders");
        target.cluster_id = cluster.into();
        OpenRoute::new(
            ([127, 0, 0, 1], 1).into(),
            cluster.into(),
            target,
            RouteUse::Read,
            RouteFailure::default(),
            Box::new(()),
        )
    };
    let (staging, live) = (open("c1"), open("c2"));
    let jar = |route: Route| cookie_jar(&route.via().jar(&scope));
    let staging = jar(Route::Cluster(ClusterRoute::socket(staging)));
    let live = jar(Route::Cluster(ClusterRoute::socket(live)));
    let direct = jar(Route::Direct);
    assert!(!Arc::ptr_eq(&staging, &live));
    assert!(!Arc::ptr_eq(&staging, &direct));
    assert_eq!(cookie_jars(&scope).len(), 3);
}

/// An approval card and the pod-call gate see the route a saved request takes.
#[tokio::test]
async fn the_governed_tools_name_the_route_of_a_saved_request() {
    let (addr, _) = pod(ok).await;
    let ctx = ctx(addr).await;
    let wid: Id = "w".into();
    let environment = ctx
        .repo
        .create_environment(otto_state::NewApiEnvironment {
            workspace_id: wid.clone(),
            name: "staging".into(),
            variables: json!({}),
            secret_keys: vec![],
            k8s_route: Some(target("ingress")),
        })
        .await
        .unwrap();
    let saved = |name: &str, extras: Option<Value>| otto_state::NewApiRequest {
        id: None,
        workspace_id: wid.clone(),
        collection_id: None,
        name: name.into(),
        method: "GET".into(),
        url: "http://orders.shop.svc/".into(),
        headers: json!([]),
        query: json!([]),
        body_mode: "none".into(),
        body: String::new(),
        auth: json!({"type": "none"}),
        ssh_connection_id: None,
        k8s_route: None,
        extras,
        position: 0,
    };
    let plain = ctx.repo.create_request(saved("plain", None)).await.unwrap();
    let direct = json!({"settings": {"send_direct": true}});
    let direct = ctx.repo.create_request(saved("direct", Some(direct))).await;
    let direct = direct.unwrap();

    let routes = |id: Id, env: Option<Id>| {
        let (repo, wid) = (ctx.repo.clone(), wid.clone());
        async move {
            let args = json!({"request_id": id, "environment_id": env});
            governed_routes(&repo, &wid, "api_execute", &args).await
        }
    };
    let env = Some(environment.id.clone());
    assert_eq!(
        routes(plain.id.clone(), env.clone()).await,
        [target("ingress")]
    );
    assert!(routes(plain.id.clone(), None).await.is_empty());
    assert!(routes(direct.id, env).await.is_empty());
    let card = saved_request_target(&ctx.repo, &wid, &plain.id, Some(&environment.id)).await;
    assert_eq!(
        card.as_deref(),
        Some("GET orders.shop.svc through service/ingress:8080 in shop")
    );
}

/// A stored secret goes only through a route a person set up.
#[tokio::test]
async fn a_stored_secret_needs_a_route_a_person_chose() {
    let (addr, _) = pod(ok).await;
    let ctx = ctx(addr).await;
    let wid: Id = "w".into();
    let row = |route: Option<ForwardTarget>, extras: Option<Value>| otto_state::NewApiRequest {
        id: None,
        workspace_id: wid.clone(),
        collection_id: None,
        name: "orders".into(),
        method: "GET".into(),
        url: "http://orders.shop.svc/".into(),
        headers: json!([]),
        query: json!([]),
        body_mode: "none".into(),
        body: String::new(),
        auth: json!({"type": "none"}),
        ssh_connection_id: None,
        k8s_route: route,
        extras,
        position: 0,
    };
    ctx.repo.create_request(row(None, None)).await.unwrap();
    let by_agent = json!({"agent": {"session_id": "s1"}});
    let theirs = row(Some(target("orders")), Some(by_agent));
    ctx.repo.create_request(theirs).await.unwrap();

    let mut req = request("GET", "http://orders.shop.svc/");
    req.headers = json!([{"key": "Authorization", "value": "Bearer {{token}}"}]);
    let vars = json!({"token": "tk"}).as_object().unwrap().clone();
    let blob = BTreeMap::from([("token".to_string(), "tk".to_string())]);
    let keys = ["token".to_string()];
    let check = || async {
        let store = Some(&ctx.secrets);
        find_unbound_secret(
            &ctx.repo, store, &wid, &req, &vars, &vars, &blob, &keys, None,
        )
        .await
        .unwrap()
    };
    let unbound = check().await.expect("the route is an agent's choice");
    assert_eq!(unbound.target, "service/orders:8080 in shop");

    let own = row(Some(target("orders")), None);
    ctx.repo.create_request(own).await.unwrap();
    assert!(check().await.is_none());
}
