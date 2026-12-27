//! The secrets of remote work. Every program of this person can write to Otto's
//! database, so no row there names a secret, says what one is, or decides who
//! gets it.

use std::sync::Arc;

use otto_core::secrets::{delete_async, get_async, put_async, SecretStore};
use otto_core::{Error, Result};

use crate::ident::TOKEN_PREFIX;
use crate::remote::Remote;
use crate::seal;
use crate::store::{ComputerRow, Store};

const COMPUTER: &str = "remote-work-computer-";

/// Where the token for a computer is. The row has a place too, for the previous
/// build; it is not believed.
pub fn token_ref(computer: &str) -> String {
    format!("{COMPUTER}{computer}")
}

/// Where the fingerprint of its key is: the token goes to whoever has that key.
/// Beside the token and not in it, so the previous build can still read that.
pub fn key_ref(computer: &str) -> String {
    format!("{COMPUTER}{computer}-key")
}

pub fn usable(token: &str) -> bool {
    token.starts_with(TOKEN_PREFIX) && token.len() <= 200
}

/// Keep the token for a computer, for the one with this key.
pub async fn keep(
    secrets: &Arc<dyn SecretStore>,
    computer: &str,
    token: &str,
    key_pin: &str,
) -> Result<()> {
    put_async(secrets, &key_ref(computer), key_pin).await?;
    let kept = put_async(secrets, &token_ref(computer), token).await;
    if kept.is_err() {
        let _ = delete_async(secrets, &key_ref(computer)).await;
    }
    kept
}

pub async fn forget(secrets: &Arc<dyn SecretStore>, computer: &str) -> Result<()> {
    delete_async(secrets, &token_ref(computer)).await?;
    // Only now: a token without it would go to whoever the row names.
    delete_async(secrets, &key_ref(computer)).await
}

/// The way to a paired computer.
pub async fn remote(
    secrets: &Arc<dyn SecretStore>,
    store: &Store,
    c: &ComputerRow,
) -> Result<Remote> {
    let token = get_async(secrets, &token_ref(&c.id)).await?;
    let token = token.filter(|t| usable(t)).ok_or_else(|| {
        Error::Conflict(format!(
            "the key for {} is not in the Keychain: remove it and pair it again",
            c.name
        ))
    })?;
    let key = match get_async(secrets, &key_ref(&c.id)).await? {
        Some(key) => key,
        // Paired by a build that kept it in the database only. This once the
        // database is believed: whoever changed the row before the first start of
        // this build gets the token, as they could have until then.
        None => {
            put_async(secrets, &key_ref(&c.id), &c.key_pin).await?;
            c.key_pin.clone()
        }
    };
    Remote::of(c, store, token, key)
}

/// The secret store for the rest of Otto. Other features read a secret by a name
/// from their own rows, and send it to an address from there: what is kept here
/// does not exist for them.
pub fn for_others(all: Arc<dyn SecretStore>) -> Arc<dyn SecretStore> {
    Arc::new(Others(all))
}

struct Others(Arc<dyn SecretStore>);

fn is_ours(name: &str) -> bool {
    let name = name.trim().to_ascii_lowercase();
    name == seal::KEY || name == seal::WORK_KEY || name.starts_with(COMPUTER)
}

// Blocking as the store it stands before: callers take the `_async` functions.
#[allow(clippy::disallowed_methods)]
impl SecretStore for Others {
    fn put(&self, key: &str, value: &str) -> Result<()> {
        if is_ours(key) {
            return Err(Error::Forbidden("this name is taken by Otto itself".into()));
        }
        self.0.put(key, value)
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        if is_ours(key) {
            return Ok(None);
        }
        self.0.get(key)
    }

    fn delete(&self, key: &str) -> Result<()> {
        if is_ours(key) {
            return Ok(());
        }
        self.0.delete(key)
    }

    fn get_cached(&self, key: &str) -> Option<Option<String>> {
        if is_ours(key) {
            return Some(None);
        }
        self.0.get_cached(key)
    }
}
