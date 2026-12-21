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

/// `scheme://host[:port]` of a URL, lower-cased — what a secret is bound to.
/// Path, query, fragment and userinfo are ignored; an unparseable value is
/// returned trimmed and lower-cased as-is (so any change still counts).
pub fn url_origin(url: &str) -> String {
    let s = url.trim().to_ascii_lowercase();
    let Some((scheme, rest)) = s.split_once("://") else {
        return s;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match (scheme, host.strip_suffix(":443"), host.strip_suffix(":80")) {
        ("https", Some(h), _) | ("http", _, Some(h)) => h,
        _ => host,
    };
    format!("{scheme}://{host}")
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
            url_origin("HTTPS://Api.X.com:443/v1?q"),
            "https://api.x.com"
        );
        assert_eq!(url_origin("https://u:p@a.com/x"), "https://a.com");
        assert_ne!(
            url_origin("https://a.com"),
            url_origin("https://a.com:8443")
        );
        assert_ne!(url_origin("https://a.com"), url_origin("https://evil.com"));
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
