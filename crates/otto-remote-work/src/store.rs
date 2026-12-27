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
}

/// A computer a person here just let in.
pub struct NewClient {
    pub name: String,
    pub token_hash: String,
    pub ip: String,
    pub rights: Rights,
}

#[derive(Debug, Clone)]
pub struct ClientRow {
    pub id: Id,
    pub name: String,
    /// Of the token it came with. An id alone proves nothing: other programs of
    /// this person can write to these tables.
    pub token_hash: String,
    pub created_at: String,
    pub last_seen_at: String,
    pub last_ip: Option<String>,
    pub can_work: bool,
    pub can_control: bool,
}
from_row!(ClientRow {
    id,
    name,
    token_hash,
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
            "SELECT id, name, token_hash, created_at, MAX(seen) AS last_seen_at, last_ip, \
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

/// An allowed computer as it is in the file, with its code.
#[derive(Clone, PartialEq, Eq)]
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
#[derive(Default, PartialEq, Eq)]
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

    /// Its code in the table of those that run commands.
    pub fn work_code_with(&self, key: &str) -> String {
        crate::seal::code(key, &("work", &self.id, &self.name, &self.token_hash))
    }

    /// Whether the row of a computer that runs commands is as its pairing wrote it.
    pub fn is_known(&self, key: &str) -> bool {
        let want = self.work_code_with(key);
        self.code
            .as_deref()
            .is_some_and(|c| crate::ident::same(c, &want))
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
    /// The last: the person said yes to macOS. Without that nobody gets control.
    Rights(Id, Rights, bool),
    /// Take every right of a computer; with a token hash only the rows with that.
    Remove(Id, Option<String>),
    Allow(Box<NewClient>),
}

/// What a change is written with.
#[derive(Clone, Copy)]
pub struct With<'a> {
    /// The state it was decided on, and whether that is as a person left it.
    pub judged: &'a ControlState,
    pub trusted: bool,
    /// New codes over everything, with this key.
    pub key: Option<&'a str>,
    /// The key of the rows of computers that run commands.
    pub work: Option<&'a str>,
}

pub struct Wrote {
    pub done: bool,
    /// The computer that was removed.
    pub name: Option<String>,
    /// What is there now. None: something else wrote to it as well.
    pub now: Option<ControlState>,
}

impl Wrote {
    fn yes() -> Self {
        Self {
            done: true,
            name: None,
            now: None,
        }
    }

    fn no() -> Self {
        Self {
            done: false,
            name: None,
            now: None,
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

    /// The row of a computer that may run commands.
    pub async fn worker_client(&self, id: &str) -> Result<Option<SealedClient>> {
        sqlx::query_as("SELECT id, name, token_hash, code FROM remote_work_clients WHERE id = ?")
            .bind(id)
            .fetch_optional(&self.pool)
            .await
            .map_err(db)
    }

    /// One change, and with a key new codes over everything, in one step.
    /// `done: false`: what it is about is not there (any more), and nothing
    /// changed.
    pub async fn control_write(&self, op: &ControlOp, with: With<'_>) -> Result<Wrote> {
        let mut tx = self.pool.begin().await.map_err(db)?;
        // Changes nothing: from here on nobody else writes to the file.
        sqlx::query("UPDATE remote_work_host SET updated_at = updated_at WHERE id = 1")
            .execute(&mut *tx)
            .await
            .map_err(db)?;
        let same = control_state(&mut tx).await? == *with.judged;
        // New codes would say that a person allowed what is there now.
        if with.key.is_some() && !same {
            return Err(Error::Conflict(
                "these settings were changed meanwhile. Try again".into(),
            ));
        }
        let mut wrote = match op {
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
            ControlOp::Rights(id, rights, asked) => {
                let sealed = with.trusted && same;
                set_client_rights(&mut tx, id, *rights, *asked, sealed, with.work).await?
            }
            ControlOp::Remove(id, token) => remove_client(&mut tx, id, token.as_deref()).await?,
            ControlOp::Allow(new) => allow_client(&mut tx, new, with.work).await?,
        };
        if !wrote.done {
            return Ok(wrote);
        }
        if let Some(key) = with.key {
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
        if same {
            wrote.now = Some(control_state(&mut tx).await?);
        }
        tx.commit().await.map_err(db)?;
        Ok(wrote)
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

/// What both tables keep of a computer, and the code each has of its own.
struct Whole {
    name: String,
    token_hash: String,
    created_at: String,
    last_seen_at: String,
    last_ip: Option<String>,
    work_code: Option<String>,
    code: Option<String>,
}
from_row!(Whole {
    name,
    token_hash,
    created_at,
    last_seen_at,
    last_ip,
    work_code,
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
             (id, name, token_hash, created_at, last_seen_at, last_ip, code) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id)
        .bind(&c.name)
        .bind(&c.token_hash)
        .bind(&c.created_at)
        .bind(&c.last_seen_at)
        .bind(&c.last_ip)
        .bind(&c.work_code)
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

/// Out of both tables. The second: it had the right to control.
async fn take_client(
    conn: &mut SqliteConnection,
    id: &str,
    token_hash: Option<&str>,
) -> Result<Option<(Whole, bool)>> {
    let mut rows: [Option<Whole>; 2] = [None, None];
    // The control row first: a trigger deletes it with the other one.
    for (row, gone) in rows.iter_mut().zip([
        "DELETE FROM remote_control_clients WHERE id = ?1 \
         AND token_hash = COALESCE(?2, token_hash) RETURNING name, token_hash, \
         created_at, last_seen_at, last_ip, NULL AS work_code, code",
        "DELETE FROM remote_work_clients WHERE id = ?1 \
         AND token_hash = COALESCE(?2, token_hash) RETURNING name, token_hash, \
         created_at, last_seen_at, last_ip, code AS work_code, NULL AS code",
    ]) {
        *row = sqlx::query_as(gone)
            .bind(id)
            .bind(token_hash)
            .fetch_optional(&mut *conn)
            .await
            .map_err(db)?;
    }
    Ok(match rows {
        [Some(mut control), work] => {
            control.work_code = work.and_then(|w| w.work_code);
            Some((control, true))
        }
        [None, work] => work.map(|w| (w, false)),
    })
}

async fn remove_client(
    conn: &mut SqliteConnection,
    id: &str,
    token_hash: Option<&str>,
) -> Result<Wrote> {
    let name = take_client(conn, id, token_hash)
        .await?
        .map(|(c, _)| c.name);
    Ok(Wrote {
        done: name.is_some(),
        name,
        now: None,
    })
}

/// `sealed`: the rows of those that may control are as a person left them.
async fn set_client_rights(
    conn: &mut SqliteConnection,
    id: &str,
    rights: Rights,
    asked: bool,
    sealed: bool,
    work_key: Option<&str>,
) -> Result<Wrote> {
    let Some((mut c, had_control)) = take_client(conn, id, None).await? else {
        return Ok(Wrote::no());
    };
    let row = SealedClient {
        id: id.to_string(),
        name: c.name.clone(),
        token_hash: c.token_hash.clone(),
        code: c.work_code.clone(),
    };
    if had_control {
        // Its own code vouches for it.
        if let Some(key) = work_key.filter(|_| sealed) {
            c.work_code = Some(row.work_code_with(key));
        }
    } else if rights.control {
        if !asked {
            return Err(Error::Conflict(
                "this computer was changed meanwhile. Try again".into(),
            ));
        }
        if !work_key.is_some_and(|key| row.is_known(key)) {
            return Err(crate::seal::pair_again(&c.name));
        }
    }
    add_client(conn, id, rights, &c).await?;
    Ok(Wrote::yes())
}

async fn allow_client(
    conn: &mut SqliteConnection,
    new: &NewClient,
    work_key: Option<&str>,
) -> Result<Wrote> {
    let row = SealedClient {
        id: otto_core::new_id(),
        name: new.name.clone(),
        token_hash: new.token_hash.clone(),
        code: None,
    };
    let at = now();
    let c = Whole {
        work_code: work_key.map(|key| row.work_code_with(key)),
        name: row.name,
        token_hash: row.token_hash,
        created_at: at.clone(),
        last_seen_at: at,
        last_ip: Some(new.ip.clone()),
        code: None,
    };
    add_client(conn, &row.id, new.rights, &c).await?;
    Ok(Wrote::yes())
}
