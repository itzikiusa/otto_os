//! Phone pairing + device tokens (`phone_pairings`, `phone_devices`).
//!
//! The flow (docs/features/phone-access.md):
//!
//! 1. A person on the Mac creates a pairing → a single-use **code** (32 random
//!    bytes, hex) that the QR carries. Only its SHA-256 is stored; it expires
//!    after [`PAIRING_CODE_TTL_SECS`] and a user has at most one outstanding
//!    pairing (a new one expires the previous).
//! 2. The phone **claims** the code (public route, tailnet peers only): the row
//!    moves `waiting → claimed` atomically (so a code works once), records the
//!    device label / peer address and mints a 6-digit **confirmation code**
//!    both screens show, plus a **poll secret** (hashed) the phone polls with.
//! 3. The person on the Mac **approves** (or denies) within
//!    [`APPROVAL_WINDOW_SECS`].
//! 4. The phone's next **poll** atomically moves `approved → consumed` and only
//!    then mints the device token, so the raw token exists exactly once, in
//!    that one response, and is never stored.
//!
//! A device token authenticates as its owner (`AuthContext::device_id` set),
//! with a sliding idle expiry ([`DEVICE_IDLE_DAYS`]) capped by an absolute one
//! ([`DEVICE_ABSOLUTE_DAYS`]). It is never cached (a revoke is immediate) and
//! is refused from any peer that is neither the tailnet nor this Mac.

use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::time::{Duration as StdDuration, Instant};

use chrono::{DateTime, Duration, Utc};
use otto_core::domain::User;
use otto_core::phone::{PairingStatus, PairingView, PhoneDevice};
use otto_core::{new_id, Error, Id, Result};
use otto_state::DbPool;
use rand::rand_core::UnwrapErr;
use rand::rngs::SysRng;
use rand::Rng;
use sqlx::Row;

use crate::tokens::{generate_otp, signal_revocation, token_hash};

/// Prefix carried by newly-minted phone device tokens so `AuthRepo` routes
/// them directly to `phone_devices` without an `auth_sessions` miss first.
/// Kept at 64 total chars (`otto_dev_` + 55 hex chars = 220 bits of entropy).
pub const DEVICE_TOKEN_PREFIX: &str = "otto_dev_";
/// Short in-memory grace window allowing a phone whose approval response was
/// dropped in transit to retry `poll` with the same secret without losing its
/// newly-registered device. Cleared immediately on first device use or revoke.
const POLL_GRACE_TTL: StdDuration = StdDuration::from_secs(30);
const POLL_GRACE_CAP: usize = 64;

/// Whether `token` carries the recognized phone device-token prefix.
pub fn is_device_token(token: &str) -> bool {
    token.starts_with(DEVICE_TOKEN_PREFIX)
}

struct GraceEntry {
    poll_secret_hash: String,
    device_id: Id,
    token_hash: String,
    expires_at: Instant,
    outcome: PollOutcome,
}

fn grace_cache() -> &'static Mutex<HashMap<Id, GraceEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<Id, GraceEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn store_grace(pairing_id: Id, entry: GraceEntry) {
    let mut map = grace_cache().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    map.retain(|_, v| v.expires_at > now);
    if map.len() >= POLL_GRACE_CAP {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, v)| v.expires_at)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
    map.insert(pairing_id, entry);
}

/// Constant-time byte equality for secret hashes.
fn ct_eq_str(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

fn lookup_grace(pairing_id: &str, poll_secret_hash: &str) -> Option<(Id, PollOutcome)> {
    let mut map = grace_cache().lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let entry = map.get(pairing_id)?;
    if entry.expires_at <= now {
        map.remove(pairing_id);
        return None;
    }
    ct_eq_str(&entry.poll_secret_hash, poll_secret_hash)
        .then(|| (entry.device_id.clone(), entry.outcome.clone()))
}

fn evict_grace_by_token_hash(hash: &str) {
    let mut map = grace_cache().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, v| v.token_hash != hash);
}

fn evict_grace_by_device_id(device_id: &str) {
    let mut map = grace_cache().lock().unwrap_or_else(|e| e.into_inner());
    map.retain(|_, v| v.device_id != device_id);
}

fn evict_grace_all() {
    let mut map = grace_cache().lock().unwrap_or_else(|e| e.into_inner());
    map.clear();
}

/// How long a QR code can be opened after it is shown.
pub const PAIRING_CODE_TTL_SECS: i64 = 120;
/// How long the person on the Mac has to approve once a phone claimed it, and
/// how long the phone then has to collect its token.
pub const APPROVAL_WINDOW_SECS: i64 = 120;
/// Sliding idle expiry of a device token.
pub const DEVICE_IDLE_DAYS: i64 = 30;
/// Absolute lifetime of a device token.
pub const DEVICE_ABSOLUTE_DAYS: i64 = 180;
/// Minimum gap between two `last_seen_at` / `last_ip` writes.
const DEVICE_TOUCH_SECS: i64 = 300;
/// Longest stored device name.
pub const DEVICE_NAME_MAX: usize = 64;

/// Outcome of a phone's poll.
#[derive(Debug, Clone)]
pub enum PollOutcome {
    Pending,
    Denied,
    Expired,
    /// The device token (raw, shown once), the validated landing route and the
    /// new device's row.
    Approved {
        token: String,
        next: Option<String>,
        device: Box<PhoneDevice>,
    },
}

/// What a successful claim hands the phone.
#[derive(Debug, Clone)]
pub struct Claimed {
    pub pairing_id: Id,
    pub poll_secret: String,
    pub confirm_code: String,
    pub expires_at: String,
}

/// A device token resolved by [`DevicesRepo::authenticate`].
#[derive(Debug, Clone)]
pub struct DeviceAuth {
    pub device_id: Id,
    pub user_id: Id,
}

fn random_hex32() -> String {
    let mut buf = [0u8; 32];
    UnwrapErr(SysRng).fill_bytes(&mut buf);
    hex::encode(buf)
}

fn parse_ts(s: &str) -> Result<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(s)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|e| Error::Internal(format!("bad timestamp '{s}': {e}")))
}

fn db(ctx: &'static str) -> impl Fn(sqlx::Error) -> Error {
    move |e| Error::Internal(format!("{ctx}: {e}"))
}

/// Trim and bound a device name (control characters dropped).
pub fn clean_device_name(raw: &str) -> Option<String> {
    let s: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .take(DEVICE_NAME_MAX)
        .collect();
    let s = s.trim().to_string();
    (!s.is_empty()).then_some(s)
}

macro_rules! device_cols {
    () => {
        "id, name, user_agent, created_at, last_seen_at, last_ip, idle_expires_at, expires_at"
    };
}

fn device_from_row(r: &sqlx::sqlite::SqliteRow, current: Option<&str>) -> PhoneDevice {
    let id: String = r.get("id");
    PhoneDevice {
        current: current == Some(id.as_str()),
        id: Id::from(id),
        name: r.get("name"),
        user_agent: r.get("user_agent"),
        created_at: r.get("created_at"),
        last_seen_at: r.get("last_seen_at"),
        last_ip: r.get("last_ip"),
        idle_expires_at: r.get("idle_expires_at"),
        expires_at: r.get("expires_at"),
    }
}

/// Repository over the phone-access tables.
#[derive(Clone)]
pub struct DevicesRepo {
    pool: DbPool,
}

impl DevicesRepo {
    pub fn new(pool: impl Into<DbPool>) -> Self {
        Self { pool: pool.into() }
    }

    // ---- pairings ---------------------------------------------------------

    /// Start a pairing for `user_id`; returns `(id, raw code, expires_at)`.
    /// Any outstanding pairing of the user (waiting / claimed / approved) is
    /// expired first — one at a time.
    pub async fn create_pairing(
        &self,
        user_id: &Id,
        next: Option<&str>,
    ) -> Result<(Id, String, String)> {
        let now = Utc::now();
        sqlx::query(
            "UPDATE phone_pairings SET status = 'expired' \
             WHERE user_id = ? AND status IN ('waiting','claimed','approved')",
        )
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(db("expire pairings"))?;
        let id = new_id();
        let code = random_hex32();
        let expires = (now + Duration::seconds(PAIRING_CODE_TTL_SECS)).to_rfc3339();
        sqlx::query(
            "INSERT INTO phone_pairings (id, user_id, code_hash, status, next_route, created_at, expires_at) \
             VALUES (?, ?, ?, 'waiting', ?, ?, ?)",
        )
        .bind(&id)
        .bind(user_id)
        .bind(token_hash(&code))
        .bind(next)
        .bind(now.to_rfc3339())
        .bind(&expires)
        .execute(&self.pool)
        .await
        .map_err(db("create pairing"))?;
        Ok((id, code, expires))
    }

    /// The phone opens the QR. Atomic `waiting → claimed`: a code is usable
    /// exactly once, and only before it expires. Any failure is the same
    /// `NotFound` (no oracle for which codes exist).
    pub async fn claim(
        &self,
        code: &str,
        device_label: &str,
        user_agent: Option<&str>,
        peer_ip: &str,
    ) -> Result<Claimed> {
        let now = Utc::now();
        let poll_secret = random_hex32();
        let confirm = generate_otp();
        let expires = (now + Duration::seconds(APPROVAL_WINDOW_SECS)).to_rfc3339();
        let id: Option<String> = sqlx::query_scalar(
            "UPDATE phone_pairings SET status = 'claimed', claimed_at = ?, device_label = ?, \
                 user_agent = ?, peer_ip = ?, confirm_code = ?, poll_secret_hash = ?, expires_at = ? \
             WHERE code_hash = ? AND status = 'waiting' AND expires_at > ? \
             RETURNING id",
        )
        .bind(now.to_rfc3339())
        .bind(device_label)
        .bind(user_agent)
        .bind(peer_ip)
        .bind(&confirm)
        .bind(token_hash(&poll_secret))
        .bind(&expires)
        .bind(token_hash(code))
        .bind(now.to_rfc3339())
        .fetch_optional(&self.pool)
        .await
        .map_err(db("claim pairing"))?;
        let id = id.ok_or_else(|| Error::NotFound("invalid or expired pairing code".into()))?;
        Ok(Claimed {
            pairing_id: Id::from(id),
            poll_secret,
            confirm_code: confirm,
            expires_at: expires,
        })
    }

    /// The Mac-side view of one of `user_id`'s pairings.
    pub async fn pairing(&self, user_id: &Id, id: &Id) -> Result<PairingView> {
        let r = sqlx::query(
            "SELECT id, status, expires_at, device_label, peer_ip, confirm_code \
             FROM phone_pairings WHERE id = ? AND user_id = ?",
        )
        .bind(id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db("get pairing"))?
        .ok_or_else(|| Error::NotFound("pairing not found".into()))?;
        let expires: String = r.get("expires_at");
        let mut status =
            PairingStatus::parse(&r.get::<String, _>("status")).unwrap_or(PairingStatus::Expired);
        let open = matches!(
            status,
            PairingStatus::Waiting | PairingStatus::Claimed | PairingStatus::Approved
        );
        if open && parse_ts(&expires)? <= Utc::now() {
            status = PairingStatus::Expired;
        }
        let claimed = !matches!(status, PairingStatus::Waiting);
        Ok(PairingView {
            id: Id::from(r.get::<String, _>("id")),
            status,
            expires_at: expires,
            device_label: r.get("device_label"),
            peer_ip: r.get("peer_ip"),
            confirm_code: if claimed { r.get("confirm_code") } else { None },
        })
    }

    /// Approve or deny a claimed pairing (person on the Mac). Only a
    /// `claimed`, unexpired row of `user_id` moves; anything else is a
    /// `Conflict` carrying the current state.
    pub async fn decide(&self, user_id: &Id, id: &Id, approve: bool) -> Result<PairingView> {
        let now = Utc::now();
        let res = sqlx::query(
            "UPDATE phone_pairings SET status = ?, decided_at = ?, expires_at = ? \
             WHERE id = ? AND user_id = ? AND status = 'claimed' AND expires_at > ?",
        )
        .bind(if approve { "approved" } else { "denied" })
        .bind(now.to_rfc3339())
        .bind((now + Duration::seconds(APPROVAL_WINDOW_SECS)).to_rfc3339())
        .bind(id)
        .bind(user_id)
        .bind(now.to_rfc3339())
        .execute(&self.pool)
        .await
        .map_err(db("decide pairing"))?;
        let view = self.pairing(user_id, id).await?;
        if res.rows_affected() == 0 {
            return Err(Error::Conflict(format!(
                "this pairing is {} — it can no longer be decided",
                view.status.as_str()
            )));
        }
        Ok(view)
    }

    /// The phone polls with its secret. On approval the row is consumed and
    /// the device token minted in one transaction. A retry with the same
    /// secret within [`POLL_GRACE_TTL`] (before the device authenticates or is
    /// revoked) recovers a lost response without creating a second device.
    pub async fn poll(&self, pairing_id: &Id, poll_secret: &str) -> Result<PollOutcome> {
        let repo = self.clone();
        let pairing_id = pairing_id.clone();
        let poll_secret = poll_secret.to_owned();
        // A cancelled HTTP response must not strand a committed device without
        // its retry receipt. Keep the commit and receipt publication in one task.
        tokio::spawn(async move {
            static POLL_LOCKS: otto_core::keyed_lock::KeyedLocks<Id> =
                otto_core::keyed_lock::KeyedLocks::new();
            let _guard = POLL_LOCKS.lock(&pairing_id).await;
            repo.poll_locked(&pairing_id, &poll_secret).await
        })
        .await
        .map_err(|e| Error::Internal(format!("phone pairing poll: {e}")))?
    }

    async fn poll_locked(&self, pairing_id: &Id, poll_secret: &str) -> Result<PollOutcome> {
        let secret_hash = token_hash(poll_secret);
        let r = sqlx::query(
            "SELECT user_id, status, expires_at, next_route, device_label, user_agent, peer_ip \
             FROM phone_pairings WHERE id = ? AND poll_secret_hash = ?",
        )
        .bind(pairing_id)
        .bind(&secret_hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(db("poll pairing"))?
        .ok_or_else(|| Error::NotFound("pairing not found".into()))?;
        let status =
            PairingStatus::parse(&r.get::<String, _>("status")).unwrap_or(PairingStatus::Expired);
        let expired = parse_ts(&r.get::<String, _>("expires_at"))? <= Utc::now();
        match status {
            PairingStatus::Denied => return Ok(PollOutcome::Denied),
            PairingStatus::Claimed if !expired => return Ok(PollOutcome::Pending),
            PairingStatus::Approved if !expired => {}
            PairingStatus::Consumed => {
                if let Some((device_id, outcome)) = lookup_grace(pairing_id, &secret_hash) {
                    let alive: bool = sqlx::query_scalar(
                        "SELECT EXISTS(SELECT 1 FROM phone_devices WHERE id = ?)",
                    )
                    .bind(&device_id)
                    .fetch_one(&self.pool)
                    .await
                    .map_err(db("poll grace device"))?;
                    if alive {
                        return Ok(outcome);
                    }
                    evict_grace_by_device_id(&device_id);
                }
                return Ok(PollOutcome::Expired);
            }
            _ => return Ok(PollOutcome::Expired),
        }
        let user_id: String = r.get("user_id");
        let label: Option<String> = r.get("device_label");
        let ua: Option<String> = r.get("user_agent");
        let ip: Option<String> = r.get("peer_ip");
        let next: Option<String> = r.get("next_route");

        let mut tx = self.pool.begin().await.map_err(db("poll tx"))?;
        let won = sqlx::query(
            "UPDATE phone_pairings SET status = 'consumed' WHERE id = ? AND status = 'approved'",
        )
        .bind(pairing_id)
        .execute(&mut *tx)
        .await
        .map_err(db("consume pairing"))?;
        if won.rows_affected() == 0 {
            drop(tx);
            if let Some((device_id, outcome)) = lookup_grace(pairing_id, &secret_hash) {
                let alive: bool =
                    sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM phone_devices WHERE id = ?)")
                        .bind(&device_id)
                        .fetch_one(&self.pool)
                        .await
                        .map_err(db("poll race grace device"))?;
                if alive {
                    return Ok(outcome);
                }
            }
            return Ok(PollOutcome::Expired);
        }
        let now = Utc::now();
        let device_id = new_id();
        let rand_hex = random_hex32();
        let token = format!(
            "{DEVICE_TOKEN_PREFIX}{}",
            &rand_hex[..64 - DEVICE_TOKEN_PREFIX.len()]
        );
        let tok_hash = token_hash(&token);
        let expires = now + Duration::days(DEVICE_ABSOLUTE_DAYS);
        let idle = (now + Duration::days(DEVICE_IDLE_DAYS)).min(expires);
        let name = label
            .as_deref()
            .and_then(clean_device_name)
            .unwrap_or_else(|| "Phone".into());
        sqlx::query(
            "INSERT INTO phone_devices (id, user_id, token_hash, token_prefix, name, user_agent, \
                 created_at, last_seen_at, last_ip, idle_expires_at, expires_at, pairing_id) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&device_id)
        .bind(&user_id)
        .bind(&tok_hash)
        .bind(&rand_hex[..8])
        .bind(&name)
        .bind(&ua)
        .bind(now.to_rfc3339())
        .bind(now.to_rfc3339())
        .bind(&ip)
        .bind(idle.to_rfc3339())
        .bind(expires.to_rfc3339())
        .bind(pairing_id)
        .execute(&mut *tx)
        .await
        .map_err(db("insert device"))?;
        sqlx::query("UPDATE phone_pairings SET device_id = ? WHERE id = ?")
            .bind(&device_id)
            .bind(pairing_id)
            .execute(&mut *tx)
            .await
            .map_err(db("link device"))?;
        tx.commit().await.map_err(db("poll commit"))?;
        let device = self
            .device(&Id::from(user_id), &device_id, None)
            .await?
            .ok_or_else(|| Error::Internal("new device vanished".into()))?;
        let outcome = PollOutcome::Approved {
            token,
            next: next.filter(|n| !n.is_empty()),
            device: Box::new(device),
        };
        store_grace(
            pairing_id.clone(),
            GraceEntry {
                poll_secret_hash: secret_hash,
                device_id,
                token_hash: tok_hash,
                expires_at: Instant::now() + POLL_GRACE_TTL,
                outcome: outcome.clone(),
            },
        );
        Ok(outcome)
    }

    // ---- devices ------------------------------------------------------------

    /// Resolve a raw device token: unexpired (idle and absolute). Slides the
    /// idle expiry and records the peer, at most every few minutes. `None` =
    /// not a device token (or a dead one).
    pub async fn authenticate(&self, token: &str, ip: Option<&str>) -> Result<Option<DeviceAuth>> {
        let hash = token_hash(token);
        Ok(self
            .authenticate_with_user_by_hash(&hash, ip)
            .await?
            .map(|(device_id, user)| DeviceAuth {
                device_id,
                user_id: user.id,
            }))
    }

    /// Resolve a pre-hashed device token AND its non-disabled owner in one
    /// SQLite join, skipping the second `users` query and any re-hashing.
    pub async fn authenticate_with_user_by_hash(
        &self,
        hash: &str,
        ip: Option<&str>,
    ) -> Result<Option<(Id, User)>> {
        let Some(r) = sqlx::query(
            "SELECT d.id, d.user_id, d.last_seen_at, d.last_ip, d.idle_expires_at, d.expires_at, \
                    u.username, u.display_name, u.is_root, u.disabled, u.created_at \
             FROM phone_devices d JOIN users u ON u.id = d.user_id \
             WHERE d.token_hash = ?",
        )
        .bind(hash)
        .fetch_optional(&self.pool)
        .await
        .map_err(db("device authenticate"))?
        else {
            return Ok(None);
        };
        if r.get::<i64, _>("disabled") != 0 {
            return Ok(None);
        }
        let now = Utc::now();
        let idle = parse_ts(&r.get::<String, _>("idle_expires_at"))?;
        let absolute = parse_ts(&r.get::<String, _>("expires_at"))?;
        if idle <= now || absolute <= now {
            return Ok(None);
        }
        // The phone has successfully used its token: drop any pairing grace
        // replay entry so subsequent poll retries cannot re-read the token.
        evict_grace_by_token_hash(hash);

        let id: String = r.get("id");
        let last_seen_raw: String = r.get("last_seen_at");
        let last_seen = parse_ts(&last_seen_raw)?;
        let last_ip: Option<String> = r.get("last_ip");
        let ip_changed = ip.is_some() && ip != last_ip.as_deref();
        if ip_changed {
            let idle_next = (now + Duration::days(DEVICE_IDLE_DAYS)).min(absolute);
            sqlx::query(
                "UPDATE phone_devices SET last_seen_at = ?, idle_expires_at = ?, \
                     last_ip = COALESCE(?, last_ip) WHERE id = ?",
            )
            .bind(now.to_rfc3339())
            .bind(idle_next.to_rfc3339())
            .bind(ip)
            .bind(&id)
            .execute(&self.pool)
            .await
            .map_err(db("device touch"))?;
        } else if now - last_seen > Duration::seconds(DEVICE_TOUCH_SECS) {
            let idle_next = (now + Duration::days(DEVICE_IDLE_DAYS)).min(absolute);
            sqlx::query(
                "UPDATE phone_devices SET last_seen_at = ?, idle_expires_at = ? \
                 WHERE id = ? AND last_seen_at = ?",
            )
            .bind(now.to_rfc3339())
            .bind(idle_next.to_rfc3339())
            .bind(&id)
            .bind(&last_seen_raw)
            .execute(&self.pool)
            .await
            .map_err(db("device touch"))?;
        }
        let user = User {
            id: Id::from(r.get::<String, _>("user_id")),
            username: r.get("username"),
            display_name: r.get("display_name"),
            is_root: r.get::<i64, _>("is_root") != 0,
            disabled: false,
            created_at: parse_ts(&r.get::<String, _>("created_at"))?,
        };
        Ok(Some((Id::from(id), user)))
    }

    /// One of `user_id`'s devices.
    pub async fn device(
        &self,
        user_id: &Id,
        id: &str,
        current: Option<&str>,
    ) -> Result<Option<PhoneDevice>> {
        let row = sqlx::query(concat!(
            "SELECT ",
            device_cols!(),
            " FROM phone_devices WHERE id = ? AND user_id = ?"
        ))
        .bind(id)
        .bind(user_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db("get device"))?;
        Ok(row.map(|r| device_from_row(&r, current)))
    }

    /// Names of the unexpired devices any user used in the last `within_secs`.
    /// Use is recorded at most every [`DEVICE_TOUCH_SECS`], so this answers
    /// "recently", not "connected right now".
    pub async fn recently_used(&self, within_secs: i64) -> Result<Vec<String>> {
        let now_dt = Utc::now();
        let now = now_dt.to_rfc3339();
        let since_dt = Duration::try_seconds(within_secs.max(0))
            .and_then(|d| now_dt.checked_sub_signed(d))
            .unwrap_or(DateTime::<Utc>::UNIX_EPOCH);
        let since = since_dt.to_rfc3339();
        sqlx::query_scalar("SELECT name FROM phone_devices WHERE last_seen_at > ? AND expires_at > ? AND idle_expires_at > ?")
            .bind(since)
            .bind(&now)
            .bind(&now)
            .fetch_all(&self.pool)
            .await
            .map_err(db("recently used devices"))
    }

    /// `user_id`'s live devices, newest first.
    pub async fn list(&self, user_id: &Id, current: Option<&str>) -> Result<Vec<PhoneDevice>> {
        let now = Utc::now().to_rfc3339();
        let rows = sqlx::query(concat!(
            "SELECT ",
            device_cols!(),
            " FROM phone_devices WHERE user_id = ? AND expires_at > ? AND idle_expires_at > ? \
             ORDER BY created_at DESC"
        ))
        .bind(user_id)
        .bind(&now)
        .bind(&now)
        .fetch_all(&self.pool)
        .await
        .map_err(db("list devices"))?;
        Ok(rows.iter().map(|r| device_from_row(r, current)).collect())
    }

    /// Whose device this is.
    pub async fn owner_of(&self, id: &str) -> Result<Option<Id>> {
        sqlx::query_scalar("SELECT user_id FROM phone_devices WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db("device owner"))
    }

    /// Rename one of `user_id`'s devices.
    pub async fn rename(&self, user_id: &Id, id: &str, name: &str) -> Result<PhoneDevice> {
        let name = clean_device_name(name).ok_or_else(|| Error::Invalid("name is empty".into()))?;
        sqlx::query("UPDATE phone_devices SET name = ? WHERE id = ? AND user_id = ?")
            .bind(&name)
            .bind(id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db("rename device"))?;
        self.device(user_id, id, None)
            .await?
            .ok_or_else(|| Error::NotFound("device not found".into()))
    }

    /// Revoke one of `user_id`'s devices (deletes the row: the token is dead at
    /// once — device tokens are never cached). `true` iff a row went.
    pub async fn revoke(&self, user_id: &Id, id: &str) -> Result<bool> {
        let res = sqlx::query("DELETE FROM phone_devices WHERE id = ? AND user_id = ?")
            .bind(id)
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db("revoke device"))?;
        evict_grace_by_device_id(id);
        if res.rows_affected() > 0 {
            signal_revocation();
        }
        Ok(res.rows_affected() > 0)
    }

    /// Revoke every device of `user_id` (and cancel outstanding pairings).
    pub async fn revoke_all(&self, user_id: &Id) -> Result<u64> {
        sqlx::query(
            "UPDATE phone_pairings SET status = 'expired' \
             WHERE user_id = ? AND status IN ('waiting','claimed','approved')",
        )
        .bind(user_id)
        .execute(&self.pool)
        .await
        .map_err(db("expire pairings"))?;
        let res = sqlx::query("DELETE FROM phone_devices WHERE user_id = ?")
            .bind(user_id)
            .execute(&self.pool)
            .await
            .map_err(db("revoke all devices"))?;
        evict_grace_all();
        signal_revocation();
        Ok(res.rows_affected())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::AuthRepo;
    use otto_core::peer::{PeerKind, RequestPeer};
    use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};

    async fn mem_pool() -> DbPool {
        let opts = SqliteConnectOptions::new()
            .in_memory(true)
            .foreign_keys(true);
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(opts)
            .await
            .unwrap();
        otto_state::migrator().run(&pool).await.unwrap();
        pool.into()
    }

    async fn seed_user(pool: &DbPool, username: &str) -> Id {
        let id = new_id();
        sqlx::query(
            "INSERT INTO users (id, username, password_hash, display_name, is_root, created_at)
             VALUES (?, ?, 'hash', 'T', 1, ?)",
        )
        .bind(&id)
        .bind(username)
        .bind(Utc::now().to_rfc3339())
        .execute(pool)
        .await
        .unwrap();
        id
    }

    /// Pair end to end; returns the raw device token and the device id.
    async fn pair(repo: &DevicesRepo, user: &Id) -> (String, Id) {
        let (id, code, _) = repo.create_pairing(user, Some("threads/T1")).await.unwrap();
        let c = repo
            .claim(&code, "iPhone · Safari", Some("UA"), "100.1.2.3")
            .await
            .unwrap();
        assert_eq!(c.pairing_id, id);
        repo.decide(user, &id, true).await.unwrap();
        match repo.poll(&id, &c.poll_secret).await.unwrap() {
            PollOutcome::Approved {
                token,
                next,
                device,
            } => {
                assert_eq!(next.as_deref(), Some("threads/T1"));
                (token, device.id)
            }
            other => panic!("not approved: {other:?}"),
        }
    }

    #[tokio::test]
    async fn code_is_single_use_hashed_and_token_shown_once() {
        let pool = mem_pool().await;
        let repo = DevicesRepo::new(pool.clone());
        let user = seed_user(&pool, "u").await;
        let (id, code, _) = repo.create_pairing(&user, None).await.unwrap();
        // Hashed at rest: the raw code is nowhere in the row.
        let stored: String =
            sqlx::query_scalar("SELECT code_hash FROM phone_pairings WHERE id = ?")
                .bind(&id)
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_ne!(stored, code);
        assert_eq!(stored, token_hash(&code));
        let c = repo.claim(&code, "Phone", None, "100.1.2.3").await.unwrap();
        // Second claim of the same code fails.
        assert!(matches!(
            repo.claim(&code, "Phone", None, "100.9.9.9").await,
            Err(Error::NotFound(_))
        ));
        // Poll before approval: pending; wrong secret: not found.
        assert!(matches!(
            repo.poll(&id, &c.poll_secret).await.unwrap(),
            PollOutcome::Pending
        ));
        assert!(repo.poll(&id, "nope").await.is_err());
        repo.decide(&user, &id, true).await.unwrap();
        let PollOutcome::Approved { token, device, .. } =
            repo.poll(&id, &c.poll_secret).await.unwrap()
        else {
            panic!("expected approved");
        };
        assert!(is_device_token(&token));
        assert_eq!(token.len(), 64);
        // Lost-response retry with the same poll_secret during the grace window
        // returns the same token without inserting a second device.
        let PollOutcome::Approved {
            token: retry_token,
            device: retry_device,
            ..
        } = repo.poll(&id, &c.poll_secret).await.unwrap()
        else {
            panic!("expected idempotent retry during grace window");
        };
        assert_eq!(retry_token, token);
        assert_eq!(retry_device.id, device.id);
        let device_count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM phone_devices")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(device_count, 1);
        // Once the device authenticates (proving receipt), replayed polls expire.
        assert!(repo
            .authenticate(&token, Some("100.1.2.3"))
            .await
            .unwrap()
            .is_some());
        assert!(matches!(
            repo.poll(&id, &c.poll_secret).await.unwrap(),
            PollOutcome::Expired
        ));
        let hash: String = sqlx::query_scalar("SELECT token_hash FROM phone_devices")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(hash, token_hash(&token));
    }

    #[tokio::test]
    async fn expired_code_and_one_outstanding_per_user() {
        let pool = mem_pool().await;
        let repo = DevicesRepo::new(pool.clone());
        let user = seed_user(&pool, "u").await;
        let (_, first, _) = repo.create_pairing(&user, None).await.unwrap();
        let (_, second, _) = repo.create_pairing(&user, None).await.unwrap();
        // The first code was expired by the second pairing.
        assert!(repo.claim(&first, "P", None, "100.1.1.1").await.is_err());
        // Age the second past its TTL.
        sqlx::query("UPDATE phone_pairings SET expires_at = ?")
            .bind((Utc::now() - Duration::seconds(1)).to_rfc3339())
            .execute(&pool)
            .await
            .unwrap();
        assert!(repo.claim(&second, "P", None, "100.1.1.1").await.is_err());
    }

    #[tokio::test]
    async fn denied_and_late_decisions() {
        let pool = mem_pool().await;
        let repo = DevicesRepo::new(pool.clone());
        let user = seed_user(&pool, "u").await;
        let other = seed_user(&pool, "o").await;
        let (id, code, _) = repo.create_pairing(&user, None).await.unwrap();
        // Unclaimed: cannot be approved.
        assert!(matches!(
            repo.decide(&user, &id, true).await,
            Err(Error::Conflict(_))
        ));
        let c = repo.claim(&code, "P", None, "100.1.1.1").await.unwrap();
        // Another user cannot decide it.
        assert!(matches!(
            repo.decide(&other, &id, true).await,
            Err(Error::NotFound(_))
        ));
        let v = repo.decide(&user, &id, false).await.unwrap();
        assert_eq!(v.status, PairingStatus::Denied);
        assert!(matches!(
            repo.poll(&id, &c.poll_secret).await.unwrap(),
            PollOutcome::Denied
        ));
        assert!(matches!(
            repo.decide(&user, &id, true).await,
            Err(Error::Conflict(_))
        ));
    }

    /// D-016: the restart dialog's phones — devices used recently, by name.
    #[tokio::test]
    async fn recently_used_lists_devices_seen_since() {
        let pool = mem_pool().await;
        let repo = DevicesRepo::new(pool.clone());
        let user = seed_user(&pool, "u").await;
        let (_token, device_id) = pair(&repo, &user).await;
        assert_eq!(repo.recently_used(3600).await.unwrap().len(), 1);
        sqlx::query("UPDATE phone_devices SET last_seen_at = ? WHERE id = ?")
            .bind((Utc::now() - Duration::hours(2)).to_rfc3339())
            .bind(&device_id)
            .execute(&pool)
            .await
            .unwrap();
        assert!(repo.recently_used(3600).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn device_token_authenticates_until_idle_expiry_or_revoke() {
        let pool = mem_pool().await;
        let repo = DevicesRepo::new(pool.clone());
        let auth = AuthRepo::new(pool.clone());
        let user = seed_user(&pool, "u").await;
        let (token, device_id) = pair(&repo, &user).await;
        let ctx = auth.authenticate(&token).await.unwrap();
        assert_eq!(ctx.device_id.as_deref(), Some(device_id.as_str()));
        assert_eq!(ctx.real_user.id, user);
        // Idle expiry passed → refused.
        sqlx::query("UPDATE phone_devices SET idle_expires_at = ?")
            .bind((Utc::now() - Duration::seconds(1)).to_rfc3339())
            .execute(&pool)
            .await
            .unwrap();
        assert!(auth.authenticate(&token).await.is_err());
        // Revoke kills it for good.
        let (token2, id2) = pair(&repo, &user).await;
        assert!(auth.authenticate(&token2).await.is_ok());
        assert!(repo.revoke(&user, &id2).await.unwrap());
        assert!(auth.authenticate(&token2).await.is_err());
        // Password reset / revoke-all-for-user drops devices too.
        let (token3, _) = pair(&repo, &user).await;
        auth.revoke_all_for_user(&user).await.unwrap();
        assert!(auth.authenticate(&token3).await.is_err());
    }

    #[tokio::test]
    async fn device_token_refused_from_non_tailnet_peer() {
        let pool = mem_pool().await;
        let repo = DevicesRepo::new(pool.clone());
        let auth = AuthRepo::new(pool.clone());
        let user = seed_user(&pool, "u").await;
        let (token, _) = pair(&repo, &user).await;
        let lan = RequestPeer {
            ip: "192.168.1.5".parse().unwrap(),
            kind: PeerKind::Other,
        };
        let r = otto_core::auth::with_request_peer(lan, auth.authenticate(&token)).await;
        assert!(
            r.is_err(),
            "a LAN / tunnel peer must not use a device token"
        );
        // Through Otto's own tunnel: the phone, and no other credential.
        let tunnel = || RequestPeer {
            ip: "203.0.113.9".parse().unwrap(),
            kind: PeerKind::Tunnel,
        };
        let r = otto_core::auth::with_request_peer(tunnel(), auth.authenticate(&token)).await;
        assert!(r.is_ok());
        let (login, _) = auth.issue_api_token(&user, Some("ui")).await.unwrap();
        assert!(auth.authenticate(&login).await.is_ok());
        let r = otto_core::auth::with_request_peer(tunnel(), auth.authenticate(&login)).await;
        assert!(
            r.is_err(),
            "only a paired phone comes in through the tunnel"
        );
        let ts = RequestPeer {
            ip: "100.70.0.2".parse().unwrap(),
            kind: PeerKind::Tailnet,
        };
        let r = otto_core::auth::with_request_peer(ts, auth.authenticate(&token)).await;
        assert!(r.is_ok());
        let ip: Option<String> = sqlx::query_scalar("SELECT last_ip FROM phone_devices")
            .fetch_one(&pool)
            .await
            .unwrap();
        assert_eq!(ip.as_deref(), Some("100.70.0.2"));
    }

    #[test]
    fn device_names_are_bounded() {
        assert_eq!(
            clean_device_name("  My\u{7}Phone  ").as_deref(),
            Some("MyPhone")
        );
        assert!(clean_device_name("   ").is_none());
        assert_eq!(
            clean_device_name(&"x".repeat(200)).unwrap().len(),
            DEVICE_NAME_MAX
        );
    }

    #[tokio::test]
    async fn approval_extends_collection_window_and_grace_survives_expiry_edge() {
        let pool = mem_pool().await;
        let repo = DevicesRepo::new(pool.clone());
        let user = seed_user(&pool, "u").await;
        let (id, code, _) = repo.create_pairing(&user, None).await.unwrap();
        let c = repo.claim(&code, "Phone", None, "100.1.2.3").await.unwrap();
        // Simulate approval right before the original claim deadline: decide()
        // extends expires_at by APPROVAL_WINDOW_SECS so a delayed poll succeeds.
        let near_deadline = (Utc::now() + Duration::seconds(2)).to_rfc3339();
        sqlx::query("UPDATE phone_pairings SET expires_at = ? WHERE id = ?")
            .bind(&near_deadline)
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        let decided = repo.decide(&user, &id, true).await.unwrap();
        assert!(parse_ts(&decided.expires_at).unwrap() > parse_ts(&near_deadline).unwrap());
        let PollOutcome::Approved { token, .. } = repo.poll(&id, &c.poll_secret).await.unwrap()
        else {
            panic!("expected approved");
        };
        // Even if expires_at passes immediately after consumption, an in-grace
        // retry (within POLL_GRACE_TTL) still recovers the lost response.
        sqlx::query("UPDATE phone_pairings SET expires_at = ? WHERE id = ?")
            .bind((Utc::now() - Duration::seconds(5)).to_rfc3339())
            .bind(&id)
            .execute(&pool)
            .await
            .unwrap();
        let PollOutcome::Approved {
            token: retry_token, ..
        } = repo.poll(&id, &c.poll_secret).await.unwrap()
        else {
            panic!("expected grace recovery after expires_at boundary");
        };
        assert_eq!(retry_token, token);
    }

    #[test]
    fn grace_lookup_matches_secret_hash_in_constant_time() {
        assert!(ct_eq_str("abcdef0123456789", "abcdef0123456789"));
        assert!(!ct_eq_str("abcdef0123456789", "abcdef0123456788"));
        assert!(!ct_eq_str("short", "longer"));
        let id = Id::from("pair-ct-test".to_string());
        store_grace(
            id.clone(),
            GraceEntry {
                poll_secret_hash: "expected-hash".into(),
                token_hash: "tok-hash".into(),
                device_id: Id::from("dev-ct".to_string()),
                expires_at: Instant::now() + std::time::Duration::from_secs(30),
                outcome: PollOutcome::Denied,
            },
        );
        assert!(lookup_grace("pair-ct-test", "wrong-hash").is_none());
        assert!(lookup_grace("pair-ct-test", "expected-hash").is_some());
        evict_grace_by_device_id("dev-ct");
    }

    #[tokio::test]
    async fn recently_used_handles_extreme_within_secs_without_panic() {
        let pool = mem_pool().await;
        let repo = DevicesRepo::new(pool);
        assert!(repo.recently_used(i64::MAX).await.unwrap().is_empty());
        assert!(repo.recently_used(i64::MIN).await.unwrap().is_empty());
    }
}
