//! The pool of forwards against a fake `kubectl`: a script that prints the port
//! of a listener the test owns. Access, confirmation and audit are driven
//! through the crate's door in `tests/fake_kubectl.rs`.

use super::*;
use std::path::PathBuf;

/// What stands behind the forwarded port.
enum Pod {
    /// Accepts and holds connections, like a server waiting for a request.
    Serves,
    /// Closes every connection, as kubectl does when nothing listens.
    Refuses,
}

struct Fake {
    dir: tempfile::TempDir,
}

impl Fake {
    /// `script` runs after the call is counted; `$PORT` is the pod's port and
    /// `$DIR` a directory for signals.
    async fn new(pod: Pod, script: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((socket, _)) = listener.accept().await {
                if matches!(pod, Pod::Serves) {
                    held.push(socket);
                }
            }
        });
        let path = dir.path().join("kubectl");
        let text = format!(
            "#!/bin/sh\nDIR='{}'\nPORT={port}\necho \"$@\" >> \"$DIR/calls\"\n{script}\n",
            dir.path().display()
        );
        std::fs::write(&path, text).unwrap();
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        Self { dir }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    async fn kubectl(&self) -> Result<Kubectl> {
        Ok(Kubectl {
            program: self.path("kubectl").display().to_string(),
            base: Vec::new(),
            base_stream: Vec::new(),
            env: Vec::new(),
            api_prefix: String::new(),
            reauth: None,
        })
    }

    fn calls(&self) -> Vec<String> {
        std::fs::read_to_string(self.path("calls"))
            .unwrap_or_default()
            .lines()
            .map(str::to_string)
            .collect()
    }
}

const FORWARDS_OK: &str = r#"echo "Forwarding from 127.0.0.1:$PORT -> 8080"; exec sleep 300"#;

fn target(name: &str) -> ForwardTarget {
    ForwardTarget {
        cluster_id: "c1".into(),
        namespace: "shop".into(),
        kind: ForwardKind::Service,
        name: name.into(),
        port: 8080,
    }
}

fn pool() -> Forwards {
    Forwards::new(Duration::from_secs(60), 8)
}

async fn refused(script: &str) -> Error {
    let fake = Fake::new(Pod::Serves, script).await;
    let pool = pool();
    let result = pool.lease(&target("orders"), || fake.kubectl()).await;
    assert_eq!(pool.len(), 0, "a forward that never started is not kept");
    result.err().expect("the forward must not start")
}

#[tokio::test]
async fn callers_at_the_same_time_share_one_forward() {
    let fake = Fake::new(Pod::Serves, FORWARDS_OK).await;
    let pool = pool();
    let orders = target("orders");
    let (a, b, c) = tokio::join!(
        pool.lease(&orders, || fake.kubectl()),
        pool.lease(&orders, || fake.kubectl()),
        pool.lease(&orders, || fake.kubectl()),
    );
    let (a, b, c) = (a.unwrap(), b.unwrap(), c.unwrap());
    assert_eq!(a.local_addr(), b.local_addr());
    assert_eq!(b.local_addr(), c.local_addr());
    assert!(a.local_addr().ip().is_loopback());
    assert_eq!(
        fake.calls(),
        ["port-forward -n shop service/orders 0:8080 --address 127.0.0.1 --pod-running-timeout=8s"]
    );

    let _other = pool
        .lease(&target("carts"), || fake.kubectl())
        .await
        .unwrap();
    assert_eq!(fake.calls().len(), 2, "another target is another forward");
}

#[tokio::test]
async fn only_an_idle_forward_is_closed() {
    let fake = Fake::new(Pod::Serves, FORWARDS_OK).await;
    let pool = Forwards::new(Duration::ZERO, 8);
    let lease = pool
        .lease(&target("orders"), || fake.kubectl())
        .await
        .unwrap();
    pool.reap();
    assert_eq!(
        pool.len(),
        1,
        "a leased forward stays, however long it takes"
    );
    drop(lease);
    pool.reap();
    assert_eq!(pool.len(), 0);
}

#[tokio::test]
async fn a_full_pool_gives_up_an_unused_forward_but_never_a_leased_one() {
    let fake = Fake::new(Pod::Serves, FORWARDS_OK).await;
    let pool = Forwards::new(Duration::from_secs(60), 1);
    drop(
        pool.lease(&target("orders"), || fake.kubectl())
            .await
            .unwrap(),
    );
    let carts = pool
        .lease(&target("carts"), || fake.kubectl())
        .await
        .unwrap();
    assert_eq!(pool.len(), 1);
    let full = pool.lease(&target("orders"), || fake.kubectl()).await;
    assert!(matches!(full, Err(Error::Conflict(_))));
    assert!(carts.live.usable());
}

#[tokio::test]
async fn a_forward_whose_pod_went_away_is_opened_again() {
    let fake = Fake::new(
        Pod::Serves,
        r#"echo "Forwarding from 127.0.0.1:$PORT -> 8080"
[ -e "$DIR/gone" ] && exec sleep 300
while [ ! -e "$DIR/gone" ]; do sleep 0.05; done
echo "error: lost connection to pod" >&2
exit 1"#,
    )
    .await;
    let pool = pool();
    let orders = target("orders");
    let first = pool.lease(&orders, || fake.kubectl()).await.unwrap();
    std::fs::write(fake.path("gone"), "").unwrap();
    for _ in 0..100 {
        if first.failure().is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let why = first.failure().expect("the loss is noted");
    assert!(why.contains("went away"), "{why}");
    let second = pool.lease(&orders, || fake.kubectl()).await.unwrap();
    assert!(second.failure().is_none());
    assert_eq!(fake.calls().len(), 2);
}

#[tokio::test]
async fn removing_a_cluster_ends_its_forwards_even_while_leased() {
    let fake = Fake::new(Pod::Serves, FORWARDS_OK).await;
    let pool = pool();
    let lease = pool
        .lease(&target("orders"), || fake.kubectl())
        .await
        .unwrap();
    pool.end(|t| t.cluster_id == "another");
    assert_eq!(pool.len(), 1);
    pool.end(|t| t.cluster_id == "c1");
    assert_eq!(pool.len(), 0);
    assert!(lease.failure().unwrap().contains("changed or removed"));
    let ended = tokio::time::timeout(Duration::from_secs(5), async {
        while lease.live.usable() || matches!(lock(&lease.live.child).try_wait(), Ok(None)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    ended.await.expect("kubectl is killed");
}

#[tokio::test]
async fn only_a_change_of_its_own_cluster_disturbs_a_forward_that_opens() {
    // Another cluster goes away while this one opens, every time it tries.
    let fake = Fake::new(Pod::Serves, FORWARDS_OK).await;
    let pool = pool();
    let orders = target("orders");
    let opened = pool.lease(&orders, || {
        pool.end(|t| t.cluster_id == "another");
        fake.kubectl()
    });
    assert!(opened.await.is_ok());
    assert_eq!(fake.calls().len(), 1);

    // Its own cluster changes once: opened again, with the cluster as it is now.
    let billing = target("billing");
    let changed = AtomicBool::new(false);
    let opened = pool.lease(&billing, || {
        if !changed.swap(true, Ordering::SeqCst) {
            pool.end(|t| t.cluster_id == "c1");
        }
        fake.kubectl()
    });
    assert!(opened.await.is_ok());
    assert_eq!(fake.calls().len(), 3);
    assert!(lock(&pool.starting).is_empty());
}

#[tokio::test]
async fn a_stopped_pool_opens_nothing() {
    let fake = Fake::new(Pod::Serves, FORWARDS_OK).await;
    let pool = pool();
    pool.closed.store(true, Ordering::SeqCst);
    assert!(pool
        .lease(&target("orders"), || fake.kubectl())
        .await
        .is_err());
    assert!(fake.calls().is_empty());
}

#[tokio::test]
async fn a_port_nothing_listens_on_is_named() {
    let fake = Fake::new(
        Pod::Refuses,
        r#"echo "Forwarding from 127.0.0.1:$PORT -> 8080"
echo "E0101 an error occurred forwarding 5000 -> 8080: error forwarding port 8080 to pod abc, uid : failed to connect to localhost:8080 inside namespace: dial tcp4 127.0.0.1:8080: connect: connection refused" >&2
exec sleep 300"#,
    )
    .await;
    let result = pool().lease(&target("orders"), || fake.kubectl()).await;
    let error = result.err().unwrap().to_string();
    assert!(error.contains("nothing listens on port 8080"), "{error}");
    assert!(error.contains("wrong port"), "{error}");
}

#[tokio::test]
async fn each_reason_a_forward_does_not_start_has_its_own_words() {
    let e = refused(
        r#"echo 'Error from server (Forbidden): pods "orders-1" is forbidden: User "dev" cannot create resource "pods/portforward" in API group "" in the namespace "shop"' >&2; exit 1"#,
    )
    .await;
    assert!(matches!(e, Error::Forbidden(_)), "{e}");
    assert!(
        e.to_string().contains("may not port-forward in shop"),
        "{e}"
    );

    let e = refused(r#"echo 'error: timed out waiting for the condition' >&2; exit 1"#).await;
    assert!(
        e.to_string().contains("no ready pod behind service orders"),
        "{e}"
    );

    let e =
        refused(r#"echo 'error: Service orders does not have a service port 8080' >&2; exit 1"#)
            .await;
    assert!(matches!(e, Error::Invalid(_)), "{e}");
    assert!(
        e.to_string().contains("service orders has no port 8080"),
        "{e}"
    );

    let e = refused(
        r#"echo 'Unable to connect to the server: getting credentials: exec: executable aws failed with exit code 255' >&2; exit 1"#,
    )
    .await;
    assert!(e.to_string().contains(cli::CREDENTIALS_REJECTED_MSG), "{e}");

    let e =
        refused(r#"echo 'Error from server (NotFound): services "orders" not found' >&2; exit 1"#)
            .await;
    assert!(matches!(e, Error::NotFound(_)), "{e}");
}

#[tokio::test]
async fn a_missing_kubectl_is_named() {
    let fake = Fake::new(Pod::Serves, FORWARDS_OK).await;
    let missing = || async {
        let mut k = fake.kubectl().await?;
        k.program = fake.path("absent/kubectl").display().to_string();
        Ok(k)
    };
    let error = pool()
        .lease(&target("orders"), missing)
        .await
        .err()
        .unwrap();
    assert!(error.to_string().contains("not installed"), "{error}");
}

#[test]
fn a_change_in_production_needs_a_person_and_the_name() {
    let t = target("orders");
    let ask = |allowed, person, confirm| RouteAsk {
        target: &t,
        allowed,
        what: "POST /orders",
        person,
        confirm,
    };
    let prod = |ask: RouteAsk<'_>| confirmed(&ask, Environment::Prod, "live", &t);
    assert!(prod(ask(RouteUse::Read, false, None)).is_ok());
    assert!(prod(ask(RouteUse::Change, true, Some(" orders "))).is_ok());
    let asks = prod(ask(RouteUse::Change, true, None)).unwrap_err();
    assert!(matches!(&asks, Error::Conflict(m) if m.starts_with(NEEDS_CONFIRM)));
    assert!(matches!(
        prod(ask(RouteUse::Change, true, Some("order"))),
        Err(Error::Conflict(_))
    ));
    // An agent's own word is not a confirmation.
    assert!(matches!(
        prod(ask(RouteUse::Change, false, Some("orders"))),
        Err(Error::Forbidden(_))
    ));
    let staging = ask(RouteUse::Change, false, None);
    assert!(confirmed(&staging, Environment::Staging, "staging", &t).is_ok());
}
