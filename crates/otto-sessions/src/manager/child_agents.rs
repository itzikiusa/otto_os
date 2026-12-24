//! The working child agents of a live session, for its status task
//! ([`super::status_classify`] docs, rule 1): background agents, teammates and
//! the agents they start. [`otto_transcript::children`] says what counts as one
//! and when it is working; this module finds the parent's files, asks on the
//! status tick, and keeps the answer for everything that must not stop the
//! session meanwhile.

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use dashmap::DashMap;
use otto_core::domain::{Session, SessionStatus};
use otto_core::Id;
use otto_pty::PtyHandle;
use otto_state::SessionsRepo;
use otto_transcript::children::{ChildFamily, ChildWatch, OwnTurn};

use super::opencode_agents::{named_session, OpencodeWatch};
use super::status_classify::{Clock, Reading, QUIET_PROBE_INTERVAL};
use super::SessionManager;

/// After its last child ended a session stays Working this long: the CLI hands
/// the child's answer to the parent, which starts a turn of its own. In 24 such
/// hand-overs of a real Claude session the turn began after 0.2 to 1.3 seconds.
/// Without the wait every one of them read Idle for a moment. Codex shows the
/// answer and starts no turn, so its sessions do not wait.
pub(super) const CHILD_SETTLE: Duration = Duration::from_secs(4);

/// How often a session whose files are not found yet looks for them again.
const LOCATE_RETRY: Duration = Duration::from_secs(10);

/// The children of one session as of its last status tick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct AgentsRunning {
    /// With the agy session itself while it waits for its own command.
    pub working: usize,
    /// The number the row shows: 0 while the session is Working for its own
    /// open turn, or waits for an approval.
    pub shown: usize,
    /// The row says that it waits for its own command (agy).
    pub command: bool,
}

impl AgentsRunning {
    /// What clients hear.
    pub fn told(self) -> (usize, bool) {
        (self.shown, self.command)
    }
}

pub(super) type AgentsMap = Arc<DashMap<Id, AgentsRunning>>;

impl SessionManager {
    /// Work that no status shows goes on in `id`: an engine drives its turn, or
    /// agents it started run, perhaps behind an approval dialog. It must not be
    /// stopped.
    pub(super) fn engine_or_agents_busy(&self, id: &Id) -> bool {
        self.engine_turn_open(id) || self.agents.get(id).is_some_and(|a| a.working > 0)
    }

    /// The probe for the children of `session`'s process `handle`. `None` for a
    /// CLI that leaves no trace of them.
    pub(super) fn child_probe(
        &self,
        family: &str,
        session: &Session,
        handle: &PtyHandle,
        adopted: bool,
    ) -> Option<ChildProbe> {
        let since = started_at(handle);
        if family != "opencode" {
            let repo = self.repo.clone();
            return ChildProbe::new(family, session.clone(), repo, since, adopted);
        }
        let db = otto_transcript::roots::opencode_data_dir()?.join("opencode.db");
        let named = session.provider_session_id.clone().or_else(|| {
            let spec = self.providers.get(&session.provider)?;
            named_session(&spec.args)
        });
        let shared = Arc::clone(&self.opencode_roots);
        let watch = OpencodeWatch::new(db, &session.cwd, since, adopted, named, shared);
        Some(ChildProbe::opencode(watch.kept_in(&self.repo, session)))
    }

    /// The child agents that keep `id` Working after its own turn ended.
    pub fn working_agents(&self, id: &Id) -> usize {
        self.agents.get(id).map_or(0, |a| a.shown)
    }

    /// `id` ended its turn and goes on when its own command is over.
    pub fn waits_for_command(&self, id: &Id) -> bool {
        self.agents.get(id).is_some_and(|a| a.command)
    }

    #[cfg(test)]
    pub(crate) fn set_waits_for_command(&self, id: &Id) {
        let agents = AgentsRunning {
            working: 1,
            shown: 0,
            command: true,
        };
        self.agents.insert(id.clone(), agents);
    }

    #[cfg(test)]
    pub(crate) fn set_working_agents(&self, id: &Id, n: usize) {
        let agents = AgentsRunning {
            working: n,
            shown: n,
            command: false,
        };
        self.agents.insert(id.clone(), agents);
    }
}

/// The wait after the last child ended ([`CHILD_SETTLE`]).
#[derive(Debug)]
pub(super) struct Settle {
    wait: Duration,
    working: usize,
    ended_at: Option<Instant>,
}

impl Settle {
    pub fn of(family: &str) -> Self {
        let wakes = ChildFamily::of(family) != Some(ChildFamily::Codex);
        Self {
            wait: if wakes { CHILD_SETTLE } else { Duration::ZERO },
            working: 0,
            ended_at: None,
        }
    }

    /// Fold one tick. Returns whether the session still waits for its parent
    /// turn to start.
    pub fn observe(&mut self, working: usize, own_turn: bool, now: Instant) -> bool {
        if working > 0 || own_turn {
            self.ended_at = None;
        } else if self.working > 0 {
            self.ended_at = Some(now);
        }
        self.working = working;
        self.ended_at
            .is_some_and(|t| now.saturating_duration_since(t) < self.wait)
    }
}

/// The session's status, from its `own` ([`super::status_classify::classify`])
/// and its children. An approval dialog waits for a person whoever asks.
pub(super) fn with_children(
    own: SessionStatus,
    current: SessionStatus,
    awaiting_approval: bool,
    working: usize,
    settling: bool,
) -> SessionStatus {
    let held = working > 0 || (settling && current == SessionStatus::Working);
    if held && !awaiting_approval {
        SessionStatus::Working
    } else {
        own
    }
}

/// Follows the children of one process.
pub(super) struct ChildProbe {
    source: Source,
    last_poll: Option<Instant>,
    working: usize,
    /// agy: the session's own turn ([`ChildWatch::own_turn`]).
    pub own: Option<OwnTurn>,
}

enum Source {
    Files(ChildFiles),
    Opencode(OpencodeWatch),
}

/// For the CLIs that write a transcript per child.
struct ChildFiles {
    family: ChildFamily,
    session: Session,
    repo: SessionsRepo,
    /// The start of the process.
    since: SystemTime,
    adopted: bool,
    /// The conversation's watch is the last one. Those before it belong to
    /// conversations a `/clear` ended while their agents went on.
    watches: Vec<ChildWatch>,
    next_locate: Option<Instant>,
}

impl ChildProbe {
    /// `None` for a CLI that leaves no trace of its children.
    pub fn new(
        family: &str,
        session: Session,
        repo: SessionsRepo,
        since: SystemTime,
        adopted: bool,
    ) -> Option<Self> {
        Some(Self::of(Source::Files(ChildFiles {
            family: ChildFamily::of(family)?,
            session,
            repo,
            since,
            adopted,
            watches: Vec::new(),
            next_locate: None,
        })))
    }

    /// A probe that has found its files.
    #[cfg(test)]
    pub fn of_agy(watch: ChildWatch, session: Session, repo: SessionsRepo) -> Self {
        Self::of(Source::Files(ChildFiles {
            family: ChildFamily::Agy,
            session,
            repo,
            since: SystemTime::now(),
            adopted: false,
            watches: vec![watch],
            next_locate: None,
        }))
    }

    pub fn opencode(watch: OpencodeWatch) -> Self {
        Self::of(Source::Opencode(watch))
    }

    fn of(source: Source) -> Self {
        Self {
            source,
            last_poll: None,
            working: 0,
            own: None,
        }
    }

    /// The next [`Self::working`] asks, and looks for every file that is not
    /// found yet.
    pub fn look_now(&mut self) {
        self.last_poll = None;
        if let Source::Files(files) = &mut self.source {
            files.next_locate = None;
            files.watches.iter_mut().for_each(ChildWatch::look_again);
        }
    }

    /// How many children are working. `transcript`: the session's own one, when
    /// the status probe follows it. While none is, a quiet terminal is asked
    /// as seldom as that probe asks.
    pub async fn working(
        &mut self,
        transcript: Option<PathBuf>,
        r: &Reading,
        clock: Clock,
    ) -> usize {
        match &mut self.source {
            Source::Files(files) => {
                if files.follow(transcript, clock.now).await {
                    self.last_poll = None;
                }
            }
            Source::Opencode(w) => {
                let wall = |t: Option<Instant>| {
                    let ago = clock.now.saturating_duration_since(t?);
                    clock.wall.checked_sub(ago)
                };
                w.note_input(wall(r.last_input), wall(r.last_enter), clock.wall);
            }
        }
        let asked_lately = self
            .last_poll
            .is_some_and(|t| clock.now.saturating_duration_since(t) < QUIET_PROBE_INTERVAL);
        let own = self.own.is_some_and(|t| t.open || t.waits);
        if self.working == 0 && !own && !r.moved && asked_lately {
            return 0;
        }
        self.last_poll = Some(clock.now);
        self.working = match &mut self.source {
            Source::Files(files) => {
                let working = files.poll(clock.wall).await;
                let watch = files.watches.last();
                self.own = watch.and_then(|w| w.own_turn(clock.wall));
                working
            }
            Source::Opencode(w) => w.poll(clock.wall).await,
        };
        self.working
    }
}

impl ChildFiles {
    /// Follow the conversation the session runs now. Returns whether it is
    /// another one than before.
    async fn follow(&mut self, transcript: Option<PathBuf>, now: Instant) -> bool {
        let parent = match self.family {
            ChildFamily::Claude | ChildFamily::Codex => transcript,
            ChildFamily::Agy | ChildFamily::Grok => self.locate(now).await,
        };
        let followed = self.watches.last().map(ChildWatch::parent);
        let Some(parent) = parent.filter(|p| followed != Some(p.as_path())) else {
            return false;
        };
        let (family, since) = (self.family, self.since);
        self.watches
            .push(ChildWatch::new(family, parent, since, self.adopted));
        true
    }

    async fn poll(&mut self, now: SystemTime) -> usize {
        if self.watches.is_empty() {
            return 0;
        }
        let mut watches = std::mem::take(&mut self.watches);
        let polled = tokio::task::spawn_blocking(move || {
            let counts: Vec<usize> = watches.iter_mut().map(|w| w.poll(now)).collect();
            let last = counts.len() - 1;
            let mut i = 0;
            watches.retain(|_| {
                i += 1;
                counts[i - 1] > 0 || i - 1 == last
            });
            (watches, counts.iter().sum())
        })
        .await;
        // A panic loses the watches; the next tick starts new ones.
        let working;
        (self.watches, working) = polled.unwrap_or_default();
        working
    }

    /// agy and Grok: the folder of the conversation this session runs.
    async fn locate(&mut self, now: Instant) -> Option<PathBuf> {
        if let Some(w) = self.watches.last() {
            return Some(w.parent().to_path_buf());
        }
        if self.next_locate.is_some_and(|t| now < t) {
            return None;
        }
        self.next_locate = Some(now + LOCATE_RETRY);
        if self.session.provider_session_id.is_none() {
            self.session = self.repo.get(&self.session.id).await.ok()?;
        }
        let id = self.session.provider_session_id.clone()?;
        let id = otto_core::paths::safe_component(&id)?.to_string();
        if self.family == ChildFamily::Agy {
            return Some(crate::agy::agy_cli_root().join("brain").join(id));
        }
        let sessions = grok_home().join("sessions");
        tokio::task::spawn_blocking(move || grok_session_dir(&sessions, &id))
            .await
            .ok()
            .flatten()
    }
}

/// When the process behind `handle` started. A held one may be older than this
/// daemon.
pub(super) fn started_at(handle: &PtyHandle) -> SystemTime {
    let held = handle
        .holder()
        .map(|h| h.started_at_ms)
        .filter(|ms| *ms > 0);
    held.map_or_else(SystemTime::now, |ms| {
        SystemTime::UNIX_EPOCH + Duration::from_millis(ms)
    })
}

fn grok_home() -> PathBuf {
    std::env::var_os("GROK_HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| otto_transcript::roots::home_dir().join(".grok"))
}

/// `<sessions>/<encoded cwd>/<id>`, whatever folder the session runs in.
#[allow(clippy::disallowed_methods)] // called on the blocking pool
fn grok_session_dir(sessions: &std::path::Path, id: &str) -> Option<PathBuf> {
    std::fs::read_dir(sessions)
        .ok()?
        .flatten()
        .map(|cwd| cwd.path().join(id))
        .find(|dir| dir.is_dir())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_grok_session_is_found_by_its_id_in_any_folder() {
        let home = tempfile::tempdir().unwrap();
        let sessions = home.path().join("sessions");
        assert_eq!(super::grok_session_dir(&sessions, "sid"), None);
        std::fs::create_dir_all(sessions.join("%2Ftmp%2Fother/s1")).unwrap();
        let dir = sessions.join("%2Ftmp%2Frepo/sid");
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(super::grok_session_dir(&sessions, "sid"), Some(dir));
    }
}
