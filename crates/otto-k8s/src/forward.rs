//! Shared port-forwards into a cluster, leased by the features that send
//! somewhere: an API request, a WebSocket, a message connection.
//!
//! One `kubectl port-forward` per [`ForwardTarget`], opened once however many
//! callers ask at the same time, kept while a [`LeasedForward`] lives and
//! closed [`IDLE`] after the last one. A forward whose kubectl ended or lost its
//! pod is replaced on the next lease. Removing or re-pointing the cluster
//! ([`forget`]) and stopping the daemon ([`shutdown`]) end them at once.
//!
//! [`K8sService::open_forward`] is the door for a request somebody makes: it
//! applies the Kubernetes page's rules (cluster and namespace access, the
//! production confirmation, an audit line) and then leases.

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use otto_core::domain::{Environment, User};
use otto_core::k8s_route::{OpenRoute, RouteAsk, RouteFailure, RouteUse, NEEDS_CONFIRM};
use otto_core::keyed_lock::KeyedLocks;
use otto_core::{Error, Id, Result};
use serde_json::json;
use tokio::io::AsyncReadExt;

pub use otto_core::k8s_route::{ForwardKind, ForwardTarget};

use crate::cli::{self, Kubectl};
use crate::clusters::{self, Clusters};
use crate::monitor::scrape::{spawn_port_forward, PortForward, PortForwardError};
use crate::K8sCtx;

/// How long a forward nobody leases stays up.
pub const IDLE: Duration = Duration::from_secs(600);
/// Most forwards alive at once; each is a resident kubectl.
pub const MAX_OPEN: usize = 24;
/// kubectl looks for a running pod this long…
const POD_WAIT: &str = "--pod-running-timeout=8s";
/// …and the whole start, cluster login included, may take this long.
const READY: Duration = Duration::from_secs(20);
/// A forward unused for longer than this is tried before it is handed out: its
/// pod may be gone and kubectl only notices on the next connection.
const PROBE_AFTER: Duration = Duration::from_secs(20);
/// How long a tried connection may take to fail.
const PROBE_WAIT: Duration = Duration::from_millis(400);

/// One running `kubectl port-forward`.
struct Live {
    child: Mutex<tokio::process::Child>,
    addr: SocketAddr,
    failure: RouteFailure,
    last_used: Mutex<Instant>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Live {
    fn usable(&self) -> bool {
        self.failure.get().is_none() && matches!(lock(&self.child).try_wait(), Ok(None))
    }

    fn idle_for(&self) -> Duration {
        lock(&self.last_used).elapsed()
    }

    fn kill(&self) {
        let _ = lock(&self.child).start_kill();
    }
}

/// A forward in use. Dropping it lets the idle timer close the forward.
pub struct LeasedForward {
    live: Arc<Live>,
}

impl LeasedForward {
    fn new(live: Arc<Live>) -> Self {
        *lock(&live.last_used) = Instant::now();
        Self { live }
    }

    /// Where to connect: a loopback port that ends in the cluster.
    pub fn local_addr(&self) -> SocketAddr {
        self.live.addr
    }

    /// Why connections through it fail, once kubectl said so.
    pub fn failure(&self) -> Option<String> {
        self.live.failure.get()
    }
}

impl Drop for LeasedForward {
    fn drop(&mut self) {
        *lock(&self.live.last_used) = Instant::now();
    }
}

/// The pool behind the leases. The daemon has one; tests make their own.
struct Forwards {
    live: Mutex<HashMap<ForwardTarget, Arc<Live>>>,
    opening: KeyedLocks<ForwardTarget>,
    /// The targets being opened, and whether their forward was ended on purpose
    /// meanwhile: it is then not added afterwards. Other targets don't matter.
    starting: Mutex<HashMap<ForwardTarget, bool>>,
    closed: AtomicBool,
    idle: Duration,
    max: usize,
}

static FORWARDS: LazyLock<Forwards> = LazyLock::new(|| Forwards::new(IDLE, MAX_OPEN));

impl Forwards {
    fn new(idle: Duration, max: usize) -> Self {
        Self {
            live: Default::default(),
            opening: KeyedLocks::new(),
            starting: Default::default(),
            closed: AtomicBool::new(false),
            idle,
            max,
        }
    }

    /// The running forward to `target`; a dead one is dropped from the pool.
    fn running(&self, target: &ForwardTarget) -> Option<Arc<Live>> {
        let mut live = lock(&self.live);
        let found = live.get(target)?;
        if found.usable() {
            return Some(found.clone());
        }
        live.remove(target);
        None
    }

    /// A lease on the forward to `target`, opening it with the handle `kubectl`
    /// builds when there is none.
    async fn lease<F, Fut>(&self, target: &ForwardTarget, kubectl: F) -> Result<LeasedForward>
    where
        F: Fn() -> Fut,
        Fut: Future<Output = Result<Kubectl>>,
    {
        self.reap();
        if let Some(live) = self.running(target) {
            if live.idle_for() < PROBE_AFTER {
                return Ok(LeasedForward::new(live));
            }
        }
        let _flight = self.opening.lock(target).await;
        if let Some(live) = self.running(target) {
            let lease = LeasedForward::new(live);
            if reaches(lease.local_addr(), &lease.live.failure).await {
                return Ok(lease);
            }
            lock(&self.live).remove(target);
        }
        // Ended on purpose while it opened: once more, with the cluster as it
        // is now.
        for _ in 0..2 {
            if self.closed.load(Ordering::SeqCst) {
                return Err(Error::Conflict("Otto is stopping".into()));
            }
            let starting = Starting::new(&self.starting, target);
            let live = Arc::new(open(&kubectl().await?, target).await?);
            let mut pool = lock(&self.live);
            if starting.ended() {
                live.kill();
                continue;
            }
            make_room(&mut pool, self.max)?;
            pool.insert(target.clone(), live.clone());
            return Ok(LeasedForward::new(live));
        }
        Err(Error::Conflict(
            "the cluster changed while its port was being forwarded; send again".into(),
        ))
    }

    /// Close what nobody leased for a while and forget what already ended.
    fn reap(&self) {
        lock(&self.live).retain(|_, live| {
            live.usable() && (Arc::strong_count(live) > 1 || live.idle_for() < self.idle)
        });
    }

    /// End every forward `of` picks, leased or not.
    fn end(&self, of: impl Fn(&ForwardTarget) -> bool) {
        let mut pool = lock(&self.live);
        for (target, ended) in lock(&self.starting).iter_mut() {
            *ended |= of(target);
        }
        pool.retain(|target, live| {
            let ends = of(target);
            if ends {
                live.failure
                    .set("the port-forward was closed because its cluster was changed or removed");
                live.kill();
            }
            !ends
        });
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        lock(&self.live).len()
    }
}

/// One target's entry in `Forwards::starting`, gone however the opening ends.
/// `Forwards::opening` lets only one opening per target run.
struct Starting<'a> {
    all: &'a Mutex<HashMap<ForwardTarget, bool>>,
    target: &'a ForwardTarget,
}

impl<'a> Starting<'a> {
    fn new(all: &'a Mutex<HashMap<ForwardTarget, bool>>, target: &'a ForwardTarget) -> Self {
        lock(all).insert(target.clone(), false);
        Self { all, target }
    }

    fn ended(&self) -> bool {
        lock(self.all).get(self.target).copied().unwrap_or(true)
    }
}

impl Drop for Starting<'_> {
    fn drop(&mut self) {
        lock(self.all).remove(self.target);
    }
}

/// Drop the longest unused forward when the pool is full of them.
fn make_room(pool: &mut HashMap<ForwardTarget, Arc<Live>>, max: usize) -> Result<()> {
    while pool.len() >= max {
        let oldest = pool
            .iter()
            .filter(|(_, live)| Arc::strong_count(live) == 1)
            .max_by_key(|(_, live)| live.idle_for())
            .map(|(target, _)| target.clone());
        let Some(oldest) = oldest else {
            return Err(Error::Conflict(format!(
                "{max} port-forwards are in use; close a stream or wait for a request to finish"
            )));
        };
        pool.remove(&oldest);
    }
    Ok(())
}

/// Start the forward and check that something answers behind it.
async fn open(k: &Kubectl, target: &ForwardTarget) -> Result<Live> {
    let live = match start(k, target).await {
        Err(e) if cli::should_reauth(&e, k.reauth.is_some()) => {
            let Some(reauth) = k.reauth.as_ref() else {
                return Err(e);
            };
            tracing::info!("k8s: cached exec token rejected — dropping it and retrying once");
            start(&(reauth.0)().await?, target).await?
        }
        other => other?,
    };
    if reaches(live.addr, &live.failure).await {
        return Ok(live);
    }
    let cause = live.failure.get();
    live.kill();
    Err(Error::Upstream(cause.unwrap_or_else(|| {
        format!("the port-forward to {} closed at once", target.label())
    })))
}

async fn start(k: &Kubectl, target: &ForwardTarget) -> Result<Live> {
    let object = format!("{}/{}", target.kind.as_str(), target.name);
    let failure = RouteFailure::default();
    let (note, about) = (failure.clone(), target.clone());
    let spec = PortForward {
        namespace: &target.namespace,
        object: &object,
        port: target.port,
        flags: &[POD_WAIT],
        ready: READY,
    };
    let started = spawn_port_forward(k, spec, move |line| {
        if let Some(cause) = running_failure(line, &about) {
            note.set(cause);
        }
    })
    .await;
    match started {
        Ok((child, port)) => Ok(Live {
            child: Mutex::new(child),
            addr: SocketAddr::from(([127, 0, 0, 1], port)),
            failure,
            last_used: Mutex::new(Instant::now()),
        }),
        Err(PortForwardError::Spawn(e)) => Err(cli::spawn_error(&k.program, &e)),
        Err(PortForwardError::Exited(stderr)) => Err(start_failure(&k.program, &stderr, target)),
        Err(PortForwardError::NotReady) => Err(Error::Upstream(format!(
            "the cluster did not open {} within {} s",
            target.label(),
            READY.as_secs()
        ))),
    }
}

/// Whether a connection through `addr` holds. kubectl accepts it locally in any
/// case and closes it when the pod is gone or nothing listens on the port.
async fn reaches(addr: SocketAddr, failure: &RouteFailure) -> bool {
    let Ok(mut socket) = tokio::net::TcpStream::connect(addr).await else {
        return false;
    };
    let mut byte = [0u8; 1];
    if let Ok(Ok(0) | Err(_)) = tokio::time::timeout(PROBE_WAIT, socket.read(&mut byte)).await {
        // Closed: by the far side, or by kubectl, which then says why.
        for _ in 0..10 {
            if failure.get().is_some() {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    failure.get().is_none()
}

/// Name the reason a forward never started, from kubectl's error output.
fn start_failure(program: &str, stderr: &str, target: &ForwardTarget) -> Error {
    let line = cli::redact(&cli::first_meaningful_line(stderr));
    let lower = stderr.to_ascii_lowercase();
    let what = format!("{} {}", target.kind.as_str(), target.name);
    let has = |needles: &[&str]| needles.iter().any(|n| lower.contains(n));
    if cli::is_unauthorized_stderr(stderr)
        || has(&[
            "getting credentials",
            "token has expired",
            "expiredtoken",
            "sso session",
        ])
    {
        return Error::Invalid(format!("{}: {line}", cli::CREDENTIALS_REJECTED_MSG));
    }
    if lower.contains("forbidden") && lower.contains("portforward") {
        return Error::Forbidden(format!(
            "this cluster login may not port-forward in {} (it needs \"create\" on pods/portforward): {line}",
            target.namespace
        ));
    }
    if has(&["does not have a service port", "does not have a named port"]) {
        return Error::Invalid(format!("{what} has no port {}", target.port));
    }
    if has(&["without a selector"]) {
        return Error::Invalid(format!(
            "{what} has no selector, so there is no pod to forward to; pick a pod instead"
        ));
    }
    if has(&[
        "pod is not running",
        "timed out waiting for the condition",
        "no pods found",
        "no running pods",
    ]) {
        return Error::Upstream(format!(
            "no ready pod behind {what} in {}: {line}",
            target.namespace
        ));
    }
    if has(&["(notfound)"]) {
        return Error::NotFound(format!("{what} in namespace {}", target.namespace));
    }
    if has(&[
        "unable to connect to the server",
        "i/o timeout",
        "no such host",
        "was refused - did you specify",
    ]) {
        return Error::Upstream(format!("the cluster cannot be reached: {line}"));
    }
    cli::classify_failure(program, stderr)
}

/// What a line kubectl prints while forwarding means for the connections
/// through it; `None` for a line that is not a failure.
fn running_failure(line: &str, target: &ForwardTarget) -> Option<String> {
    let lower = line.to_ascii_lowercase();
    if lower.contains("connection refused") {
        return Some(format!(
            "nothing listens on port {} behind {} {} (wrong port, or the app is still starting)",
            target.port,
            target.kind.as_str(),
            target.name
        ));
    }
    if lower.contains("lost connection to pod")
        || lower.contains("network namespace")
        || lower.contains("container not running")
        || (lower.contains("pod") && lower.contains("not found"))
    {
        return Some(format!(
            "the pod behind {} {} went away; the next send opens the route again",
            target.kind.as_str(),
            target.name
        ));
    }
    lower.contains("error").then(|| {
        format!(
            "the port-forward to {} broke: {}",
            target.label(),
            cli::redact(line.trim())
        )
    })
}

/// End the forwards of a cluster that was removed or points elsewhere now.
pub(crate) fn forget(cluster_id: &str) {
    FORWARDS.end(|target| target.cluster_id == cluster_id);
}

/// The daemon stops: end every forward and open none any more.
pub fn shutdown() {
    FORWARDS.closed.store(true, Ordering::SeqCst);
    FORWARDS.end(|_| true);
}

/// Close idle forwards in the background: a login into the cluster must not
/// stay open because no further send came along to sweep it.
fn ensure_reaper() {
    static STARTED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    STARTED.get_or_init(|| {
        tokio::spawn(async {
            let mut tick = tokio::time::interval(Duration::from_secs(30));
            loop {
                tick.tick().await;
                FORWARDS.reap();
            }
        });
    });
}

/// The cluster side of features outside the Kubernetes page.
#[derive(Clone)]
pub struct K8sService {
    ctx: Arc<dyn K8sCtx>,
}

impl K8sService {
    pub fn new(ctx: Arc<dyn K8sCtx>) -> Self {
        Self { ctx }
    }

    /// The shared forward to `target`. No access check: a caller that acts for
    /// somebody uses [`Self::open_forward`].
    pub async fn lease_forward(&self, target: &ForwardTarget) -> Result<LeasedForward> {
        ensure_reaper();
        let target = target.validated()?;
        FORWARDS
            .lease(&target, || async {
                let cluster = Clusters::new(&self.ctx).get(&target.cluster_id).await?;
                clusters::kubectl_for(&self.ctx, &cluster).await
            })
            .await
    }

    /// Open a route for `user`: the checks of a pod HTTP call, one audit line,
    /// then the lease. A changing use of a production cluster needs the target's
    /// name typed by a person ([`RouteAsk::confirm`]), else it answers
    /// `409 needs_confirm=k8s_prod`.
    pub async fn open_forward(&self, user: &User, ask: RouteAsk<'_>) -> Result<OpenRoute> {
        let target = ask.target.validated()?;
        crate::access::check_pod_call(
            &self.ctx.pool(),
            user,
            &target.cluster_id,
            ask.allowed.operation(),
            Some(&target.namespace),
        )
        .await?;
        let cluster = Clusters::new(&self.ctx).get(&target.cluster_id).await?;
        let opened = match confirmed(&ask, cluster.environment, &cluster.name, &target) {
            Ok(()) => self.lease_forward(&target).await,
            Err(e) => Err(e),
        };
        crate::http::audit(
            &self.ctx,
            user,
            "k8s.port_forward",
            &cluster.id,
            json!({
                "cluster": cluster.name, "context": cluster.context_name,
                "environment": cluster.environment, "ns": target.namespace,
                "kind": target.kind, "name": target.name, "port": target.port,
                "for": ask.what, "ok": opened.is_ok(),
                "error": opened.as_ref().err().map(|e| e.public_message()),
            }),
        )
        .await;
        let lease = opened?;
        Ok(OpenRoute::new(
            lease.local_addr(),
            cluster.name,
            target,
            ask.allowed,
            lease.live.failure.clone(),
            Box::new(lease),
        ))
    }

    /// The daemon-wide forwards of one cluster, for tests and diagnostics.
    pub fn open_count(&self, cluster_id: &Id) -> usize {
        lock(&FORWARDS.live)
            .keys()
            .filter(|t| &t.cluster_id == cluster_id)
            .count()
    }
}

/// The production rule: reads pass, a change needs the typed name, and only a
/// person can type it.
fn confirmed(
    ask: &RouteAsk<'_>,
    environment: Environment,
    cluster: &str,
    target: &ForwardTarget,
) -> Result<()> {
    if environment != Environment::Prod || ask.allowed == RouteUse::Read {
        return Ok(());
    }
    if !ask.person {
        return Err(Error::Forbidden(format!(
            "{} would change something on the production cluster {cluster}; a person has to send it from the API page",
            ask.what
        )));
    }
    if ask.confirm.map(str::trim) == Some(target.name.as_str()) {
        return Ok(());
    }
    Err(Error::Conflict(format!(
        "{NEEDS_CONFIRM}: {} goes to {} on the production cluster {cluster}; re-send with confirm_target \"{}\"",
        ask.what,
        target.label(),
        target.name
    )))
}

#[cfg(test)]
#[allow(clippy::disallowed_methods)] // tests: plain sync fs is fine
#[path = "forward_tests.rs"]
mod tests;
