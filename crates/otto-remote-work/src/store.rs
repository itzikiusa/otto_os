//! The rows of migrations 0332 and 0333. Every read of a job or a run by its owner names
//! the owner: an id alone never opens another computer's work.

use chrono::{Duration, SecondsFormat, Utc};
use otto_core::{Error, Id, Result};
use otto_state::DbPool;
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, SqliteConnection};

use crate::types::RunState;

/// A computer that ran nothing here for this long must be paired again.
const CLIENT_IDLE_DAYS: i64 = 90;
/// Ended runs and jobs are kept this long.
pub const KEEP_DAYS: i64 = 30;

pub fn now() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

pub fn after(d: Duration) -> String {
    (Utc::now() + d).to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn db(e: sqlx::Error) -> Error {
    Error::Internal(format!("remote work: {e}"))
}

/// `FromRow` by column name: this workspace builds sqlx without its macros.
macro_rules! from_row {
    ($row:ident { $($col:ident),+ $(,)? }) => {
        impl<'r> sqlx::FromRow<'r, SqliteRow> for $row {
            fn from_row(r: &'r SqliteRow) -> std::result::Result<Self, sqlx::Error> {
                Ok(Self { $($col: r.try_get(stringify!($col))?),+ })
            }
        }
    };
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostRow {
    pub enabled: bool,
    pub max_jobs: u32,
    /// 0 = half of this Mac's cores.
    pub cpu_limit: u32,
}

/// Whether, and what of this Mac, other computers may control.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ControlRow {
    pub enabled: bool,
    /// None = every screen and app.
    pub apps: Option<Vec<String>>,
    pub relock: bool,
    /// The person here pressed Stop.
    pub stopped: bool,
}

/// What a computer may do here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rights {
    pub work: bool,
    pub control: bool,
}

impl Rights {
    pub fn as_str(self) -> &'static str {
        match (self.work, self.control) {
            (true, true) => "both",
            (true, false) => "work",
            (false, true) => "control",
            (false, false) => "none",
        }
    }

    /// Nothing, for a word this Otto does not know.
    fn parse(s: &str) -> Self {
        Self {
            work: matches!(s, "work" | "both"),
            control: matches!(s, "control" | "both"),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct PairingRow {
    pub id: Id,
    pub client_name: String,
    pub peer_ip: String,
    pub commitment: String,
    pub nonce: String,
    pub code: Option<String>,
    pub poll_secret_hash: Option<String>,
    pub status: String,
    pub expires_at: String,
}
from_row!(PairingRow {
    id,
    client_name,
    peer_ip,
    commitment,
    nonce,
    code,
    poll_secret_hash,
    status,
    expires_at
});

#[derive(Debug, Clone)]
pub struct ClientRow {
    pub id: Id,
    pub name: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub last_ip: Option<String>,
    pub can_work: bool,
    pub can_control: bool,
}
from_row!(ClientRow {
    id,
    name,
    created_at,
    last_seen_at,
    last_ip,
    can_work,
    can_control
});

/// Both tables of allowed computers as one: a computer is in the one, the other,
/// or in both with the same id and token.
macro_rules! clients_sql {
    ($rest:literal) => {
        concat!(
            "SELECT id, name, created_at, MAX(seen) AS last_seen_at, last_ip, \
             MAX(work) AS can_work, MAX(control) AS can_control FROM ( \
             SELECT id, name, token_hash, created_at, last_seen_at AS seen, last_ip, \
             1 AS work, 0 AS control FROM remote_work_clients \
             UNION ALL \
             SELECT id, name, token_hash, created_at, last_seen_at, last_ip, 0, 1 \
             FROM remote_control_clients) ",
            $rest
        )
    };
}

#[derive(Debug, Clone, Default)]
pub struct JobRow {
    pub id: Id,
    pub client_id: Id,
    pub repo_key: String,
    pub repo_name: String,
    pub subdir: String,
    pub commit_id: String,
    pub command: String,
    pub results_json: String,
    pub state: String,
    pub exit_code: Option<i64>,
    pub error: Option<String>,
    pub output_bytes: i64,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}
from_row!(JobRow {
    id,
    client_id,
    repo_key,
    repo_name,
    subdir,
    commit_id,
    command,
    results_json,
    state,
    exit_code,
    error,
    output_bytes,
    created_at,
    started_at,
    finished_at
});

#[derive(Debug, Clone)]
pub struct ComputerRow {
    pub id: Id,
    pub name: String,
    pub address: String,
    pub cert_pin: String,
    pub key_pin: String,
    pub token_ref: String,
    pub created_at: String,
    pub last_seen_at: Option<String>,
    /// The other addresses it told, as JSON.
    pub addresses: Option<String>,
    /// The one that worked last.
    pub last_address: Option<String>,
}
from_row!(ComputerRow {
    id,
    name,
    address,
    cert_pin,
    key_pin,
    token_ref,
    created_at,
    last_seen_at,
    addresses,
    last_address
});

impl ComputerRow {
    /// Its addresses beside the one a person gave.
    pub fn others(&self) -> Vec<String> {
        let all = self.addresses.as_deref().unwrap_or("[]");
        let mut all: Vec<String> = serde_json::from_str(all).unwrap_or_default();
        all.retain(|a| *a != self.address);
        all
    }
}

/// A computer that may control this Mac, as it is in the file.
pub struct SealedClient {
    pub id: Id,
    pub name: String,
    pub token_hash: String,
    pub code: Option<String>,
}
from_row!(SealedClient {
    id,
    name,
    token_hash,
    code
});

/// Everything the codes cover, and the codes. Not `Debug`: they are in no log.
#[derive(Default)]
pub struct ControlState {
    pub enabled: bool,
    pub stopped: bool,
    pub keeps_unlocked: bool,
    /// The JSON as it is written.
    pub apps: Option<String>,
    pub code: Option<String>,
    pub clients: Vec<SealedClient>,
}

impl ControlState {
    pub fn row(&self) -> ControlRow {
        ControlRow {
            enabled: self.enabled,
            // A list that cannot be read shows nothing. It must not show everything.
            apps: self
                .apps
                .as_deref()
                .map(|a| serde_json::from_str(a).unwrap_or_default()),
            relock: !self.keeps_unlocked,
            stopped: self.stopped,
        }
    }

    pub fn host_code(&self, key: &str) -> String {
        self.host_code_if(key, self.enabled, self.stopped)
    }

    /// The code these settings had while the two switches were like this.
    pub fn host_code_if(&self, key: &str, enabled: bool, stopped: bool) -> String {
        let all = ("host", enabled, stopped, self.keeps_unlocked, &self.apps);
        crate::seal::code(key, &all)
    }
}

impl SealedClient {
    pub fn code_with(&self, key: &str) -> String {
        crate::seal::code(key, &("client", &self.id, &self.name, &self.token_hash))
    }
}

/// A change of what the codes cover.
pub enum ControlOp {
    /// Nothing but new codes.
    Codes,
    Set(ControlRow),
    /// The same, and no computer keeps the right to control.
    Anew(ControlRow),
    Stopped(bool),
    /// Give a computer these rights instead of those it has. It keeps its token.
    Rights(Id, Rights),
    /// Take every right of a computer.
    Remove(Id),
    /// Turn an approved pairing into an allowed computer with this token hash,
    /// exactly once. The flag: the person gave it the right to control.
    Consume(Box<PairingRow>, String, bool),
}

pub struct Wrote {
    pub done: bool,
    /// The computer that was removed.
    pub name: Option<String>,
}

impl Wrote {
    fn yes() -> Self {
        Self {
            done: true,
            name: None,
        }
    }

    fn no() -> Self {
        Self {
            done: false,
            name: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RunRow {
    pub id: Id,
    pub user_id: Id,
    pub by_agent: bool,
    pub computer_id: Option<Id>,
    pub computer_name: String,
    pub folder: String,
    pub repo_name: String,
    pub command: String,
    pub results_json: String,
    pub state: String,
    pub submitted: bool,
    pub exit_code: Option<i64>,
    pub error: Option<String>,
    pub sent_files: i64,
    pub sent_bytes: i64,
    pub transfer_bytes: i64,
    pub output_bytes: i64,
    pub files_json: String,
    pub created_at: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
}
from_row!(RunRow {
    id,
    user_id,
    by_agent,
    computer_id,
    computer_name,
    folder,
    repo_name,
    command,
    results_json,
    state,
    submitted,
    exit_code,
    error,
    sent_files,
    sent_bytes,
    transfer_bytes,
    output_bytes,
    files_json,
    created_at,
    started_at,
    finished_at
});

#[derive(Clone)]
pub struct Store {
    pool: DbPool,
}

impl Store {
    pub fn new(pool: DbPool) -> Self {
        Self { pool }
    }

    // ---- this Mac as a worker ---------------------------------------------

    /// Off when never set, and off when the row cannot be read.
    pub async fn host(&self) -> HostRow {
        let row: Option<(bool, i64, i64)> = sqlx::query_as(
            "SELECT enabled, max_jobs, cpu_limit FROM remote_work_host WHERE id = 1",
        )
        .fetch_optional(&self.pool)
        .await
        .unwrap_or_default();
        let (enabled, max_jobs, cpu_limit) = row.unwrap_or((false, 1, 0));
        HostRow {
            enabled,
            max_jobs: max_jobs.clamp(1, 8) as u32,
            cpu_limit: cpu_limit.clamp(0, 256) as u32,
        }
    }

    pub async fn set_host(&self, h: HostRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO remote_work_host (id, enabled, max_jobs, cpu_limit, updated_at) \
             VALUES (1, ?1, ?2, ?3, ?4) \
             ON CONFLICT(id) DO UPDATE SET enabled = ?1, max_jobs = ?2, cpu_limit = ?3, \
             updated_at = ?4",
        )
        .bind(h.enabled)
        .bind(h.max_jobs)
        .bind(h.cpu_limit)
        .bind(now())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    /// What the file says about controlling this Mac, to be judged by
    /// [`crate::seal`]: nobody else reads it. Nothing at all when never set.
    pub async fn control_state(&self) -> Result<ControlState> {
        let mut conn = self.pool.acquire().await.map_err(db)?;
        control_state(&mut conn).await
    }

    /// As written, whoever wrote it.
    #[cfg(test)]
    pub async fn control(&self) -> ControlRow {
        self.control_state().await.unwrap().row()
    }

    /// One change, and with a `key` new codes over everything, in one step.
    /// `false`: what it is about is not there (any more), and nothing changed.
    pub async fn control_write(&self, op: &ControlOp, key: Option<&str>) -> Result<Wrote> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        let wrote = match op {
            ControlOp::Codes => Wrote::yes(),
            ControlOp::Set(row) => set_control(&mut tx, row).await?,
            ControlOp::Anew(row) => {
                sqlx::query("DELETE FROM remote_control_clients")
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
                set_control(&mut tx, row).await?
            }
            ControlOp::Stopped(stopped) => set_stopped(&mut tx, *stopped).await?,
            ControlOp::Rights(id, rights) => set_client_rights(&mut tx, id, *rights).await?,
            ControlOp::Remove(id) => remove_client(&mut tx, id).await?,
            ControlOp::Consume(p, token_hash, control) => {
                consume_pairing(&mut tx, p, token_hash, *control).await?
            }
        };
        if !wrote.done {
            return Ok(wrote);
        }
        if let Some(key) = key {
            let state = control_state(&mut tx).await?;
            sqlx::query("UPDATE remote_work_host SET control_code = ? WHERE id = 1")
                .bind(state.host_code(key))
                .execute(&mut *tx)
                .await
                .map_err(db)?;
            for c in &state.clients {
                sqlx::query("UPDATE remote_control_clients SET code = ? WHERE id = ?")
                    .bind(c.code_with(key))
                    .bind(&c.id)
                    .execute(&mut *tx)
                    .await
                    .map_err(db)?;
            }
        }
        tx.commit().await.map_err(db)?;
        Ok(wrote)
    }

    // ---- pairings (asked side) --------------------------------------------

    pub async fn add_pairing(&self, p: &PairingRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO remote_work_pairings \
             (id, client_name, peer_ip, commitment, nonce, status, created_at, expires_at) \
             VALUES (?, ?, ?, ?, ?, 'started', ?, ?)",
        )
        .bind(&p.id)
        .bind(&p.client_name)
        .bind(&p.peer_ip)
        .bind(&p.commitment)
        .bind(&p.nonce)
        .bind(now())
        .bind(&p.expires_at)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    pub async fn pairing(&self, id: &str) -> Result<Option<PairingRow>> {
        sqlx::query_as(
            "SELECT id, client_name, peer_ip, commitment, nonce, code, poll_secret_hash, \
             status, expires_at FROM remote_work_pairings WHERE id = ?",
        )
        .bind(id)
        .fetch_optional(&self.pool)
        .await
        .map_err(db)
    }

    /// The nonce was shown: the code exists now, and a person is asked until
    /// `expires_at`. Once per pairing.
    pub async fn reveal_pairing(
        &self,
        id: &str,
        code: &str,
        secret_hash: &str,
        expires_at: &str,
    ) -> Result<bool> {
        let r = sqlx::query(
            "UPDATE remote_work_pairings SET status = 'waiting', code = ?, \
             poll_secret_hash = ?, expires_at = ? \
             WHERE id = ? AND status = 'started' AND expires_at > ?",
        )
        .bind(code)
        .bind(secret_hash)
        .bind(expires_at)
        .bind(id)
        .bind(now())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(r.rows_affected() == 1)
    }

    /// A person's answer; only while the pairing waits for one.
    pub async fn decide_pairing(&self, id: &str, approve: bool) -> Result<bool> {
        let r = sqlx::query(
            "UPDATE remote_work_pairings SET status = ? \
             WHERE id = ? AND status = 'waiting' AND expires_at > ?",
        )
        .bind(if approve { "approved" } else { "denied" })
        .bind(id)
        .bind(now())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(r.rows_affected() == 1)
    }

    /// Yes, with these rights; only while the pairing waits for an answer.
    pub async fn approve_pairing(&self, id: &str, rights: Rights) -> Result<bool> {
        let r = sqlx::query(
            "UPDATE remote_work_pairings SET status = 'approved', rights = ? \
             WHERE id = ? AND status = 'waiting' AND expires_at > ?",
        )
        .bind(rights.as_str())
        .bind(id)
        .bind(now())
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(r.rows_affected() == 1)
    }

    /// Pairings that still need something, oldest first.
    pub async fn open_pairings(&self) -> Result<Vec<PairingRow>> {
        sqlx::query_as(
            "SELECT id, client_name, peer_ip, commitment, nonce, code, poll_secret_hash, \
             status, expires_at FROM remote_work_pairings \
             WHERE status IN ('started','waiting') AND expires_at > ? ORDER BY created_at",
        )
        .bind(now())
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    /// When this Mac neither runs work nor may be controlled, everyone who waits
    /// gets a "no".
    pub async fn deny_open_pairings(&self) -> Result<()> {
        sqlx::query(
            "UPDATE remote_work_pairings SET status = 'denied' \
             WHERE status IN ('started','waiting','approved')",
        )
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    // ---- allowed computers -------------------------------------------------

    /// The computer of a token, with its rights. Not read from any other table,
    /// and these two are read by nothing else.
    pub async fn client_by_token(&self, token_hash: &str, ip: &str) -> Result<Option<ClientRow>> {
        let row: Option<ClientRow> = sqlx::query_as(clients_sql!(
            "WHERE token_hash = ? GROUP BY id HAVING MAX(seen) > ?"
        ))
        .bind(token_hash)
        .bind(after(Duration::days(-CLIENT_IDLE_DAYS)))
        .fetch_optional(&self.pool)
        .await
        .map_err(db)?;
        if let Some(c) = &row {
            if c.last_seen_at < after(Duration::minutes(-1)) || c.last_ip.as_deref() != Some(ip) {
                for seen in [
                    "UPDATE remote_work_clients SET last_seen_at = ?, last_ip = ? WHERE id = ?",
                    "UPDATE remote_control_clients SET last_seen_at = ?, last_ip = ? WHERE id = ?",
                ] {
                    sqlx::query(seen)
                        .bind(now())
                        .bind(ip)
                        .bind(&c.id)
                        .execute(&self.pool)
                        .await
                        .map_err(db)?;
                }
            }
        }
        Ok(row)
    }

    pub async fn clients(&self) -> Result<Vec<ClientRow>> {
        sqlx::query_as(clients_sql!("GROUP BY id ORDER BY created_at"))
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    // ---- jobs (worker side) ------------------------------------------------

    /// Whether this computer may have work done here now: it is allowed, and
    /// this Mac runs work.
    pub async fn may_work(&self, client: &str) -> Result<bool> {
        let n: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM remote_work_clients c JOIN remote_work_host h \
             ON h.id = 1 AND h.enabled = 1 WHERE c.id = ?",
        )
        .bind(client)
        .fetch_one(&self.pool)
        .await
        .map_err(db)?;
        Ok(n > 0)
    }

    /// `false` when the id is taken, or when the computer may not have work done
    /// here at this moment ([`Self::may_work`], decided in the same statement).
    pub async fn add_job(&self, j: &JobRow) -> Result<bool> {
        let r = sqlx::query(
            "INSERT INTO remote_work_jobs (id, client_id, repo_key, repo_name, subdir, \
             commit_id, command, results_json, state, created_at) \
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'queued', ?9 \
             WHERE EXISTS (SELECT 1 FROM remote_work_clients WHERE id = ?2) \
             AND EXISTS (SELECT 1 FROM remote_work_host WHERE id = 1 AND enabled = 1) \
             ON CONFLICT(id) DO NOTHING",
        )
        .bind(&j.id)
        .bind(&j.client_id)
        .bind(&j.repo_key)
        .bind(&j.repo_name)
        .bind(&j.subdir)
        .bind(&j.commit_id)
        .bind(&j.command)
        .bind(&j.results_json)
        .bind(&j.created_at)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(r.rows_affected() == 1)
    }

    /// A job of this computer. Another computer's job does not exist for it.
    pub async fn job_of(&self, client: &str, id: &str) -> Result<Option<JobRow>> {
        sqlx::query_as("SELECT * FROM remote_work_jobs WHERE id = ? AND client_id = ?")
            .bind(id)
            .bind(client)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn job(&self, id: &str) -> Result<Option<JobRow>> {
        sqlx::query_as("SELECT * FROM remote_work_jobs WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    /// Queued and running jobs, oldest first.
    pub async fn open_jobs(&self) -> Result<Vec<JobRow>> {
        sqlx::query_as(
            "SELECT * FROM remote_work_jobs WHERE state IN ('queued','running') \
             ORDER BY created_at, id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    /// Every job there is a row for: its id, its computer, whether it goes on.
    pub async fn job_owners(&self) -> Result<Vec<(Id, Id, bool)>> {
        sqlx::query_as("SELECT id, client_id, state IN ('queued','running') FROM remote_work_jobs")
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    /// The output and result files of an ended job were deleted here. A sender
    /// that still asks is told, instead of getting less without a word.
    pub async fn job_files_gone(&self, id: &str, why: &str) -> Result<()> {
        sqlx::query(
            "UPDATE remote_work_jobs SET output_bytes = 0, error = COALESCE(error, ?) \
             WHERE id = ? AND state NOT IN ('queued','running')",
        )
        .bind(why)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    /// queued → running, once: whoever gets `true` starts the command. Not for a
    /// computer that was removed, nor when this Mac stopped running work.
    pub async fn claim_job(&self, id: &str) -> Result<bool> {
        let r = sqlx::query(
            "UPDATE remote_work_jobs SET state = 'running', started_at = ? \
             WHERE id = ? AND state = 'queued' \
             AND EXISTS (SELECT 1 FROM remote_work_clients c \
             WHERE c.id = remote_work_jobs.client_id) \
             AND EXISTS (SELECT 1 FROM remote_work_host WHERE id = 1 AND enabled = 1)",
        )
        .bind(now())
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(r.rows_affected() == 1)
    }

    pub async fn end_job(
        &self,
        id: &str,
        state: RunState,
        exit: Option<i64>,
        error: Option<&str>,
        output_bytes: u64,
    ) -> Result<()> {
        sqlx::query(
            "UPDATE remote_work_jobs SET state = ?, exit_code = ?, error = ?, output_bytes = ?, \
             finished_at = ? WHERE id = ? AND state IN ('queued','running')",
        )
        .bind(state.as_str())
        .bind(exit)
        .bind(error)
        .bind(output_bytes as i64)
        .bind(now())
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    // ---- computers (sending side) ------------------------------------------

    pub async fn add_computer(&self, c: &ComputerRow, by: &str) -> Result<()> {
        sqlx::query(
            "INSERT INTO remote_work_computers \
             (id, name, address, cert_pin, key_pin, token_ref, created_by, created_at, \
             last_seen_at, addresses) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)",
        )
        .bind(&c.id)
        .bind(&c.name)
        .bind(&c.address)
        .bind(&c.cert_pin)
        .bind(&c.key_pin)
        .bind(&c.token_ref)
        .bind(by)
        .bind(&c.created_at)
        .bind(&c.addresses)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    pub async fn computers(&self) -> Result<Vec<ComputerRow>> {
        sqlx::query_as(
            "SELECT id, name, address, cert_pin, key_pin, token_ref, created_at, last_seen_at, \
             addresses, last_address FROM remote_work_computers ORDER BY name, id",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    pub async fn computer(&self, id: &str) -> Result<Option<ComputerRow>> {
        Ok(self.computers().await?.into_iter().find(|c| c.id == id))
    }

    /// Another address is tried first from now on.
    pub async fn set_computer(&self, id: &str, name: &str, address: &str) -> Result<()> {
        sqlx::query(
            "UPDATE remote_work_computers SET name = ?1, \
             last_address = CASE WHEN address = ?2 THEN last_address END, address = ?2 \
             WHERE id = ?3",
        )
        .bind(name)
        .bind(address)
        .bind(id)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Lost, it costs a second the next time.
    pub async fn computer_reached(&self, id: &str, address: &str) {
        let _ = sqlx::query("UPDATE remote_work_computers SET last_address = ? WHERE id = ?")
            .bind(address)
            .bind(id)
            .execute(&self.pool)
            .await;
    }

    pub async fn set_addresses(&self, id: &str, others: &[String]) -> Result<()> {
        sqlx::query("UPDATE remote_work_computers SET addresses = ? WHERE id = ?")
            .bind(serde_json::to_string(others)?)
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    pub async fn computer_seen(&self, id: &str) {
        let _ = sqlx::query(
            "UPDATE remote_work_computers SET last_seen_at = ? \
             WHERE id = ? AND (last_seen_at IS NULL OR last_seen_at < ?)",
        )
        .bind(now())
        .bind(id)
        .bind(after(Duration::minutes(-5)))
        .execute(&self.pool)
        .await;
    }

    pub async fn remove_computer(&self, id: &str) -> Result<()> {
        sqlx::query("DELETE FROM remote_work_computers WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    // ---- runs (sending side) -----------------------------------------------

    pub async fn add_run(&self, r: &RunRow) -> Result<()> {
        sqlx::query(
            "INSERT INTO remote_work_runs (id, user_id, by_agent, computer_id, computer_name, \
             folder, repo_name, command, results_json, state, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(&r.id)
        .bind(&r.user_id)
        .bind(r.by_agent)
        .bind(&r.computer_id)
        .bind(&r.computer_name)
        .bind(&r.folder)
        .bind(&r.repo_name)
        .bind(&r.command)
        .bind(&r.results_json)
        .bind(&r.state)
        .bind(&r.created_at)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    /// Everything that changes while a run goes on.
    pub async fn save_run(&self, r: &RunRow) -> Result<()> {
        sqlx::query(
            "UPDATE remote_work_runs SET computer_id = ?, computer_name = ?, repo_name = ?, \
             state = ?, submitted = ?, exit_code = ?, error = ?, sent_files = ?, sent_bytes = ?, \
             transfer_bytes = ?, output_bytes = ?, files_json = ?, started_at = ?, \
             finished_at = ? WHERE id = ?",
        )
        .bind(&r.computer_id)
        .bind(&r.computer_name)
        .bind(&r.repo_name)
        .bind(&r.state)
        .bind(r.submitted)
        .bind(r.exit_code)
        .bind(&r.error)
        .bind(r.sent_files)
        .bind(r.sent_bytes)
        .bind(r.transfer_bytes)
        .bind(r.output_bytes)
        .bind(&r.files_json)
        .bind(&r.started_at)
        .bind(&r.finished_at)
        .bind(&r.id)
        .execute(&self.pool)
        .await
        .map_err(db)?;
        Ok(())
    }

    pub async fn run(&self, id: &str) -> Result<Option<RunRow>> {
        sqlx::query_as("SELECT * FROM remote_work_runs WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    pub async fn runs(&self, limit: u32) -> Result<Vec<RunRow>> {
        sqlx::query_as("SELECT * FROM remote_work_runs ORDER BY created_at DESC, id DESC LIMIT ?")
            .bind(limit)
            .fetch_all(&self.pool)
            .await
            .map_err(db)
    }

    /// Runs that were going on when Otto stopped.
    pub async fn open_runs(&self) -> Result<Vec<RunRow>> {
        sqlx::query_as(
            "SELECT * FROM remote_work_runs \
             WHERE state NOT IN ('done','failed','cancelled','lost') ORDER BY created_at",
        )
        .fetch_all(&self.pool)
        .await
        .map_err(db)
    }

    pub async fn remove_run(&self, id: &str) -> Result<()> {
        sqlx::query("DELETE FROM remote_work_runs WHERE id = ?")
            .bind(id)
            .execute(&self.pool)
            .await
            .map_err(db)?;
        Ok(())
    }

    /// Forget what ended long ago. Returns the ids of the removed runs and
    /// jobs, whose folders go too.
    pub async fn purge(&self) -> Result<(Vec<Id>, Vec<Id>)> {
        let old = after(Duration::days(-KEEP_DAYS));
        sqlx::query("DELETE FROM remote_work_pairings WHERE expires_at < ?")
            .bind(after(Duration::days(-1)))
            .execute(&self.pool)
            .await
            .map_err(db)?;
        let runs: Vec<(Id,)> =
            sqlx::query_as("DELETE FROM remote_work_runs WHERE finished_at < ? RETURNING id")
                .bind(&old)
                .fetch_all(&self.pool)
                .await
                .map_err(db)?;
        let jobs: Vec<(Id,)> =
            sqlx::query_as("DELETE FROM remote_work_jobs WHERE finished_at < ? RETURNING id")
                .bind(&old)
                .fetch_all(&self.pool)
                .await
                .map_err(db)?;
        let ids = |v: Vec<(Id,)>| v.into_iter().map(|r| r.0).collect();
        Ok((ids(runs), ids(jobs)))
    }
}

// ---- what the codes cover, inside one transaction -------------------------------

async fn control_state(conn: &mut SqliteConnection) -> Result<ControlState> {
    type Host = (bool, bool, bool, Option<String>, Option<String>);
    let host: Option<Host> = sqlx::query_as(
        "SELECT control_enabled, control_stopped, control_relock, control_apps, control_code \
         FROM remote_work_host WHERE id = 1",
    )
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    let clients =
        sqlx::query_as("SELECT id, name, token_hash, code FROM remote_control_clients ORDER BY id")
            .fetch_all(&mut *conn)
            .await
            .map_err(db)?;
    let mut state = ControlState {
        clients,
        ..ControlState::default()
    };
    if let Some((enabled, stopped, relock, apps, code)) = host {
        (state.enabled, state.stopped) = (enabled, stopped);
        (state.keeps_unlocked, state.apps, state.code) = (!relock, apps, code);
    }
    Ok(state)
}

async fn set_control(conn: &mut SqliteConnection, c: &ControlRow) -> Result<Wrote> {
    let apps = c.apps.as_ref().map(serde_json::to_string).transpose()?;
    sqlx::query(
        "INSERT INTO remote_work_host \
         (id, control_enabled, control_apps, control_relock, control_stopped, updated_at) \
         VALUES (1, ?1, ?2, ?3, ?4, ?5) \
         ON CONFLICT(id) DO UPDATE SET control_enabled = ?1, control_apps = ?2, \
         control_relock = ?3, control_stopped = ?4, updated_at = ?5",
    )
    .bind(c.enabled)
    .bind(apps)
    .bind(c.relock)
    .bind(c.stopped)
    .bind(now())
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(Wrote::yes())
}

async fn set_stopped(conn: &mut SqliteConnection, stopped: bool) -> Result<Wrote> {
    sqlx::query(
        "INSERT INTO remote_work_host (id, control_stopped, updated_at) VALUES (1, ?1, ?2) \
         ON CONFLICT(id) DO UPDATE SET control_stopped = ?1, updated_at = ?2",
    )
    .bind(stopped)
    .bind(now())
    .execute(conn)
    .await
    .map_err(db)?;
    Ok(Wrote::yes())
}

/// What both tables keep of a computer, and the code of the one with the right
/// to control.
struct Whole {
    name: String,
    token_hash: String,
    created_at: String,
    last_seen_at: String,
    last_ip: Option<String>,
    code: Option<String>,
}
from_row!(Whole {
    name,
    token_hash,
    created_at,
    last_seen_at,
    last_ip,
    code
});

async fn add_client(
    conn: &mut SqliteConnection,
    id: &str,
    rights: Rights,
    c: &Whole,
) -> Result<()> {
    if rights.work {
        sqlx::query(
            "INSERT INTO remote_work_clients \
             (id, name, token_hash, created_at, last_seen_at, last_ip) VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(&c.name)
        .bind(&c.token_hash)
        .bind(&c.created_at)
        .bind(&c.last_seen_at)
        .bind(&c.last_ip)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    }
    if rights.control {
        sqlx::query(
            "INSERT INTO remote_control_clients \
             (id, name, token_hash, created_at, last_seen_at, last_ip, code) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(&c.name)
        .bind(&c.token_hash)
        .bind(&c.created_at)
        .bind(&c.last_seen_at)
        .bind(&c.last_ip)
        .bind(&c.code)
        .execute(&mut *conn)
        .await
        .map_err(db)?;
    }
    Ok(())
}

async fn take_client(conn: &mut SqliteConnection, id: &str) -> Result<Option<Whole>> {
    let mut row: Option<Whole> = None;
    // The control row first: a trigger deletes it with the other one.
    for gone in [
        "DELETE FROM remote_control_clients WHERE id = ? \
         RETURNING name, token_hash, created_at, last_seen_at, last_ip, code",
        "DELETE FROM remote_work_clients WHERE id = ? \
         RETURNING name, token_hash, created_at, last_seen_at, last_ip, NULL AS code",
    ] {
        let was: Option<Whole> = sqlx::query_as(gone)
            .bind(id)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
        row = row.or(was);
    }
    Ok(row)
}

async fn remove_client(conn: &mut SqliteConnection, id: &str) -> Result<Wrote> {
    let name = take_client(conn, id).await?.map(|c| c.name);
    Ok(Wrote {
        done: name.is_some(),
        name,
    })
}

async fn set_client_rights(conn: &mut SqliteConnection, id: &str, rights: Rights) -> Result<Wrote> {
    let Some(c) = take_client(conn, id).await? else {
        return Ok(Wrote::no());
    };
    add_client(conn, id, rights, &c).await?;
    Ok(Wrote::yes())
}

async fn consume_pairing(
    conn: &mut SqliteConnection,
    p: &PairingRow,
    token_hash: &str,
    control: bool,
) -> Result<Wrote> {
    let rights: Option<(String,)> = sqlx::query_as(
        "UPDATE remote_work_pairings SET status = 'consumed', poll_secret_hash = NULL \
         WHERE id = ? AND status = 'approved' AND expires_at > ? RETURNING rights",
    )
    .bind(&p.id)
    .bind(now())
    .fetch_optional(&mut *conn)
    .await
    .map_err(db)?;
    let rights = rights.map(|r| Rights::parse(&r.0));
    // Control is what the person said, not what is written there.
    let Some(rights) = rights.filter(|r| (r.work || r.control) && r.control == control) else {
        return Ok(Wrote::no());
    };
    let at = now();
    let c = Whole {
        name: p.client_name.clone(),
        token_hash: token_hash.to_string(),
        created_at: at.clone(),
        last_seen_at: at,
        last_ip: Some(p.peer_ip.clone()),
        code: None,
    };
    add_client(conn, &otto_core::new_id(), rights, &c).await?;
    Ok(Wrote::yes())
}
