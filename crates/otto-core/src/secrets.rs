//! Secret storage abstraction. Implemented by otto-keychain (macOS Keychain,
//! file fallback); consumed by connections, git, and the server.

use std::sync::Arc;

use crate::Result;

/// Simple synchronous secret store keyed by item name.
///
/// Keychain reads are a Security.framework IPC round trip (1–10 ms, seconds
/// when the keychain is locked or prompting), so the daemon wraps its store in
/// `otto_keychain::CachingSecretStore`. Hot async callers should prefer
/// [`get_async`], which answers cache hits inline and runs misses on a blocking
/// thread instead of stalling a tokio worker.
pub trait SecretStore: Send + Sync {
    fn put(&self, key: &str, value: &str) -> Result<()>;
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn delete(&self, key: &str) -> Result<()>;

    /// Answer `key` from an in-memory cache without blocking, if this store has
    /// one: `Some(value)` is a fresh cached answer (including a cached
    /// "absent"), `None` means "not cached — call [`SecretStore::get`]".
    /// Plain stores have no cache.
    fn get_cached(&self, _key: &str) -> Option<Option<String>> {
        None
    }
}

/// Async-friendly [`SecretStore::get`]: a cache hit returns inline; a miss runs
/// the (possibly blocking) backend read on tokio's blocking pool so a slow or
/// locked keychain never parks a runtime worker.
pub async fn get_async(store: &Arc<dyn SecretStore>, key: &str) -> Result<Option<String>> {
    if let Some(hit) = store.get_cached(key) {
        return Ok(hit);
    }
    let store = store.clone();
    let key = key.to_string();
    // An XPC round trip (or a prompt): its own span, never the key.
    otto_telemetry::context::measure_result("keychain.read", async move {
        match tokio::task::spawn_blocking(move || store.get(&key)).await {
            Ok(r) => r,
            Err(e) => Err(crate::Error::Internal(format!("secret read task: {e}"))),
        }
    })
    .await
}

/// Async-friendly [`SecretStore::put`]: the backend write runs on tokio's
/// blocking pool (a Keychain write can prompt, just like a read).
pub async fn put_async(store: &Arc<dyn SecretStore>, key: &str, value: &str) -> Result<()> {
    let (store, key, value) = (store.clone(), key.to_string(), value.to_string());
    match tokio::task::spawn_blocking(move || store.put(&key, &value)).await {
        Ok(r) => r,
        Err(e) => Err(crate::Error::Internal(format!("secret write task: {e}"))),
    }
}

/// Async-friendly [`SecretStore::delete`] (blocking pool, like [`put_async`]).
pub async fn delete_async(store: &Arc<dyn SecretStore>, key: &str) -> Result<()> {
    let (store, key) = (store.clone(), key.to_string());
    match tokio::task::spawn_blocking(move || store.delete(&key)).await {
        Ok(r) => r,
        Err(e) => Err(crate::Error::Internal(format!("secret delete task: {e}"))),
    }
}

/// The refusal an edit gets when it moves an entity holding a stored secret
/// to a new address (URL / host / port / key file) without supplying the
/// secret again.
pub const ADDRESS_CHANGED_MESSAGE: &str = "The address changed: enter the key again. \
     Otto sends a stored secret only to the address it was saved for.";

/// Secret ↔ address binding, shared by every update that keeps a Keychain
/// ref beside a URL or host: a stored secret was given for ITS address, so
/// an edit that moves the address must carry the secret again — otherwise
/// whoever may edit the address could send the owner's secret to any host.
/// `Invalid` with [`ADDRESS_CHANGED_MESSAGE`] when the address changed, no new
/// secret came with the request and one is stored.
pub fn require_secret_for_moved_address(
    address_changed: bool,
    new_secret_given: bool,
    has_stored_secret: bool,
) -> Result<()> {
    if address_changed && has_stored_secret && !new_secret_given {
        return Err(crate::Error::Invalid(ADDRESS_CHANGED_MESSAGE.into()));
    }
    Ok(())
}

/// `scheme://host[:port]` of a URL — what a secret is bound to — derived by
/// the WHATWG parser the request itself uses (reqwest is built on `url`), so
/// the host compared here is the host the secret would be sent to: `\\` is a
/// path separator in http(s), userinfo is dropped, case and a default port
/// are normalised, an IDN host is compared in punycode. Path, query and
/// fragment are ignored.
///
/// `None` when the value cannot be bound to one origin: it does not parse,
/// it has an opaque origin (a non-special scheme such as `foo:` or `data:`,
/// whose origins would all serialise as `"null"`), or it carries whitespace
/// or a control character inside (the parser silently drops a tab or
/// newline — refuse to guess). Compare with [`same_url_origin`], which treats
/// `None` as a change.
pub fn url_origin(url: &str) -> Option<String> {
    let s = url.trim();
    if s.is_empty() || s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    let origin = url::Url::parse(s).ok()?.origin();
    origin.is_tuple().then(|| origin.ascii_serialization())
}

/// Whether two addresses are the same origin for a stored secret. Fails
/// closed: if either side has no origin ([`url_origin`] is `None`), the
/// address counts as changed. Two absent addresses (`None`, no URL at all)
/// are the same.
pub fn same_url_origin(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(a), Some(b)) => matches!(
            (url_origin(a), url_origin(b)),
            (Some(x), Some(y)) if x == y
        ),
        _ => false,
    }
}

/// Replace an entity's secret without ever leaving the row and the Keychain
/// out of step: `value` is written under a FRESH key (`{base_key}-{ulid}`),
/// `write` persists the row pointing at that key, and only once it succeeds
/// is the superseded `old_key` deleted. On `Err` the fresh key is deleted and
/// `old_key` is untouched, so a failed update can never pair the old address
/// with the new secret.
pub async fn swap_secret<T, F, Fut>(
    store: &Arc<dyn SecretStore>,
    base_key: &str,
    old_key: Option<&str>,
    value: &str,
    write: F,
) -> Result<T>
where
    F: FnOnce(String) -> Fut,
    Fut: std::future::Future<Output = Result<T>>,
{
    let new_key = format!("{base_key}-{}", crate::id::new_id());
    put_async(store, &new_key, value).await?;
    match write(new_key.clone()).await {
        Ok(t) => {
            if let Some(old) = old_key.filter(|o| *o != new_key) {
                let _ = delete_async(store, old).await;
            }
            Ok(t)
        }
        Err(e) => {
            let _ = delete_async(store, &new_key).await;
            Err(e)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::time::{Duration, Instant};

    /// Backend whose every call blocks the calling thread — stands in for a
    /// Keychain ACL dialog waiting on a person.
    #[derive(Default)]
    struct Slow(Mutex<HashMap<String, String>>);

    const STALL: Duration = Duration::from_millis(300);

    impl SecretStore for Slow {
        fn put(&self, key: &str, value: &str) -> Result<()> {
            std::thread::sleep(STALL);
            self.0.lock().unwrap().insert(key.into(), value.into());
            Ok(())
        }
        fn get(&self, key: &str) -> Result<Option<String>> {
            std::thread::sleep(STALL);
            Ok(self.0.lock().unwrap().get(key).cloned())
        }
        fn delete(&self, key: &str) -> Result<()> {
            std::thread::sleep(STALL);
            self.0.lock().unwrap().remove(key);
            Ok(())
        }
    }

    /// On a single-worker runtime a slow backend read/write must not stall
    /// other tasks: a 10 ms ticker keeps ticking while each call is in flight.
    #[test]
    fn slow_backend_never_parks_the_runtime_worker() {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let store: Arc<dyn SecretStore> = Arc::new(Slow::default());
        rt.block_on(async {
            let ticks = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            let t = ticks.clone();
            let ticker = tokio::spawn(async move {
                loop {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                    t.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                }
            });
            let started = Instant::now();
            put_async(&store, "k", "v").await.unwrap();
            assert_eq!(get_async(&store, "k").await.unwrap().as_deref(), Some("v"));
            delete_async(&store, "k").await.unwrap();
            assert_eq!(get_async(&store, "k").await.unwrap(), None);
            let elapsed = started.elapsed();
            ticker.abort();
            let n = ticks.load(std::sync::atomic::Ordering::SeqCst);
            // 4 calls × 300 ms ≈ 1.2 s; a blocked worker would tick ~0 times.
            assert!(elapsed >= STALL * 4, "calls really were slow: {elapsed:?}");
            assert!(
                n >= 20,
                "runtime worker was parked: only {n} ticks in {elapsed:?}"
            );
        });
    }

    /// P1-043: a backend (Keychain) read is its own span; a cache hit is not.
    #[test]
    fn a_backend_read_is_a_keychain_span() {
        struct Hit;
        impl SecretStore for Hit {
            fn put(&self, _: &str, _: &str) -> Result<()> {
                Ok(())
            }
            fn get(&self, _: &str) -> Result<Option<String>> {
                Ok(None)
            }
            fn delete(&self, _: &str) -> Result<()> {
                Ok(())
            }
            fn get_cached(&self, _: &str) -> Option<Option<String>> {
                Some(None)
            }
        }
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let (miss, hit): (Arc<dyn SecretStore>, Arc<dyn SecretStore>) =
            (Arc::new(Slow::default()), Arc::new(Hit));
        rt.block_on(async {
            let (_, names) = otto_telemetry::context::capture(get_async(&miss, "k")).await;
            assert_eq!(names, ["keychain.read"]);
            let (_, names) = otto_telemetry::context::capture(get_async(&hit, "k")).await;
            assert!(names.is_empty(), "{names:?}");
        });
    }

    #[derive(Default)]
    struct Mem(Mutex<HashMap<String, String>>);
    impl SecretStore for Mem {
        fn put(&self, k: &str, v: &str) -> Result<()> {
            self.0.lock().unwrap().insert(k.into(), v.into());
            Ok(())
        }
        fn get(&self, k: &str) -> Result<Option<String>> {
            Ok(self.0.lock().unwrap().get(k).cloned())
        }
        fn delete(&self, k: &str) -> Result<()> {
            self.0.lock().unwrap().remove(k);
            Ok(())
        }
    }

    #[test]
    fn a_moved_address_needs_the_secret_again() {
        assert!(require_secret_for_moved_address(true, false, true).is_err());
        assert!(require_secret_for_moved_address(true, true, true).is_ok());
        assert!(require_secret_for_moved_address(true, false, false).is_ok());
        assert!(require_secret_for_moved_address(false, false, true).is_ok());
        assert_eq!(
            url_origin("HTTPS://Api.X.com:443/v1?q").as_deref(),
            Some("https://api.x.com")
        );
        assert_eq!(
            url_origin("https://u:p@a.com/x").as_deref(),
            Some("https://a.com")
        );
        assert!(!same_url_origin(
            Some("https://a.com"),
            Some("https://a.com:8443")
        ));
        assert!(!same_url_origin(
            Some("https://a.com"),
            Some("https://evil.com")
        ));
    }

    /// B-1: the origin is the one the request goes to (WHATWG parsing, as
    /// reqwest does), and anything that cannot be bound to one origin counts
    /// as a changed address.
    #[test]
    fn the_secret_origin_is_the_host_the_request_reaches() {
        let same = |a: &str, b: &str| same_url_origin(Some(a), Some(b));
        // `\` is a path separator for http(s): the host is evil.com.
        assert_eq!(
            url_origin("https://evil.com\\@api.x.com").as_deref(),
            Some("https://evil.com")
        );
        assert!(!same("https://evil.com\\@api.x.com", "https://api.x.com"));
        // Userinfo is not the host.
        assert!(!same("https://api.x.com@evil.com", "https://api.x.com"));
        assert!(same("https://user:pw@api.x.com/v1", "https://api.x.com"));
        // Case and the default port are normalised; another port is not.
        assert!(same("HTTPS://API.X.COM/v1", "https://api.x.com"));
        assert!(same("https://api.x.com:443", "https://api.x.com"));
        assert!(same("http://api.x.com:80/", "http://api.x.com"));
        assert!(!same("https://api.x.com:8443", "https://api.x.com"));
        assert!(!same("http://api.x.com", "https://api.x.com"));
        // A trailing dot is another host name to the parser: changed.
        assert!(!same("https://api.x.com.", "https://api.x.com"));
        // IDN hosts compare in punycode.
        assert!(same(
            "https://bücher.example",
            "https://xn--bcher-kva.example"
        ));
        assert!(!same("https://bucher.example", "https://bücher.example"));
        // Surrounding whitespace is trimmed; whitespace or a control inside
        // (which the parser would silently drop) is refused.
        assert!(same("  https://api.x.com/ \n", "https://api.x.com"));
        for bad in [
            "https://api.x\t.com",
            "https://api.x\n.com",
            "https://api .x.com",
            "https://api.x.com/\u{0}",
        ] {
            assert_eq!(url_origin(bad), None, "{bad:?}");
            assert!(!same(bad, "https://api.x.com"), "{bad:?}");
            assert!(!same(bad, bad), "{bad:?}");
        }
        // Unparsable or opaque: no origin, so always changed — even
        // against itself.
        for bad in ["api.x.com", "not a url", "", "data:text/plain,x", "foo:bar"] {
            assert_eq!(url_origin(bad), None, "{bad:?}");
            assert!(!same(bad, bad), "{bad:?}");
        }
        // No address on either side is no move.
        assert!(same_url_origin(None, None));
        assert!(!same_url_origin(None, Some("https://api.x.com")));
    }

    #[tokio::test]
    async fn swap_secret_keeps_the_old_key_when_the_write_fails() {
        let mem = Arc::new(Mem::default());
        let store: Arc<dyn SecretStore> = mem.clone();
        store.put("k-old", "old").unwrap();
        let r: Result<()> = swap_secret(&store, "k", Some("k-old"), "new", |_| async {
            Err(crate::Error::Conflict("dup".into()))
        })
        .await;
        assert!(r.is_err());
        let all = mem.0.lock().unwrap().clone();
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all.get("k-old").map(String::as_str), Some("old"));

        let fresh = swap_secret(&store, "k", Some("k-old"), "new", |k| async move { Ok(k) })
            .await
            .unwrap();
        let all = mem.0.lock().unwrap().clone();
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all.get(&fresh).map(String::as_str), Some("new"));
    }
}
