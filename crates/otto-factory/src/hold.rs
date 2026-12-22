//! A workspace's start queue on hold: a start failed for a reason that is not
//! the item's own (the provider is away, sessions are being stopped), so the
//! next ones would fail the same way. The items wait where they were, one
//! start at a time tries again after a growing delay, and the first that
//! works lets the queue go on. In memory only: a restart tries at once.

use std::collections::{HashMap, HashSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use otto_core::{Error, Id};

/// The wait before the first try, doubled up to [`MAX_DELAY`].
const FIRST_DELAY: Duration = Duration::from_secs(3);
const MAX_DELAY: Duration = Duration::from_secs(600);
/// An item that failed this often while others started has its own problem.
const STRIKES: u32 = 5;

/// What stops every start, not only the one that met it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shared {
    /// Every session is being stopped (`POST /app/kill-sessions`, or the
    /// daemon's own exit).
    Sweep,
    /// The provider or the machine; why, as people read it.
    Away(String),
}

impl Shared {
    /// `None` when `error` is the item's own.
    pub(crate) fn of(error: &Error) -> Option<Self> {
        let away = match error {
            Error::Conflict(m) if m == "the daemon is shutting down" => return Some(Self::Sweep),
            Error::Upstream(_) => true,
            // The agent CLI did not start: missing while it is updated, or
            // the machine is out of processes or files.
            Error::Invalid(m) | Error::Internal(m) if m.starts_with("could not start ") => true,
            Error::Invalid(m) => {
                m.starts_with("structured provider '") && m.ends_with("is unavailable")
                    || m.starts_with("no enabled, installed structured provider")
            }
            Error::Internal(m) => m.contains("database is locked"),
            _ => false,
        };
        away.then(|| Self::Away(otto_flows::plain_reason(&error.public_message())))
    }

    /// Why nothing starts, on every waiting item.
    fn reason(&self) -> String {
        match self {
            Self::Sweep => "Sessions are being stopped; Otto starts it again in a moment".into(),
            Self::Away(why) => format!(
                "Starts are on hold, and Otto keeps trying: {}",
                why.trim_end_matches('.')
            ),
        }
    }
}

#[derive(Debug)]
struct Hold {
    reason: String,
    delay: Duration,
    until: Instant,
    /// The run that tries whether starts work again.
    probe: Option<Id>,
    /// Who was told, to be untold when it is over.
    told: Option<Id>,
    /// The items that failed since it began.
    failed: HashSet<Id>,
}

#[derive(Debug, Default)]
struct State {
    queues: HashMap<Id, Hold>,
    /// How often an item failed on a "shared" cause others got past.
    strikes: HashMap<Id, u32>,
}

/// What a queue may do now.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Turn {
    /// Start what the slots allow.
    Go,
    /// Start one item, rather not one of these, to see whether it works again.
    Try(Vec<Id>),
    Wait,
}

/// What a start that met a shared cause means.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Met {
    /// Others start: it is this item's problem after all.
    Own,
    /// On hold already.
    Held,
    /// Try again after this long; `first` when the hold begins here.
    Again { after: Duration, first: bool },
}

#[derive(Debug, Default)]
pub(crate) struct Holds(Mutex<State>);

impl Holds {
    pub(crate) fn turn(&self, wid: &Id, run: &Id) -> Turn {
        let mut state = self.0.lock().unwrap();
        let Some(hold) = state.queues.get_mut(wid) else {
            return Turn::Go;
        };
        if hold.probe.is_some() || hold.until > Instant::now() {
            return Turn::Wait;
        }
        hold.probe = Some(run.clone());
        Turn::Try(hold.failed.iter().cloned().collect())
    }

    /// `run`, a start of `item`, met `cause`.
    pub(crate) fn met(&self, wid: &Id, item: &Id, run: &Id, cause: &Shared) -> Met {
        let mut state = self.0.lock().unwrap();
        if *cause != Shared::Sweep && state.strikes.get(item).is_some_and(|n| *n >= STRIKES) {
            state.strikes.remove(item);
            return Met::Own;
        }
        let now = Instant::now();
        if let Some(hold) = state.queues.get_mut(wid) {
            hold.failed.insert(item.clone());
            let probed = hold.probe.as_ref() == Some(run);
            if !probed && (hold.probe.is_some() || hold.until > now) {
                return Met::Held;
            }
            hold.probe = None;
            hold.reason = cause.reason();
            hold.delay = (hold.delay * 2).min(MAX_DELAY);
            hold.until = now + hold.delay;
            return Met::Again {
                after: hold.delay,
                first: false,
            };
        }
        let hold = Hold {
            reason: cause.reason(),
            delay: FIRST_DELAY,
            until: now + FIRST_DELAY,
            probe: None,
            told: None,
            failed: HashSet::from([item.clone()]),
        };
        state.queues.insert(wid.clone(), hold);
        Met::Again {
            after: FIRST_DELAY,
            first: true,
        }
    }

    pub(crate) fn told(&self, wid: &Id, user: &Id) {
        if let Some(hold) = self.0.lock().unwrap().queues.get_mut(wid) {
            hold.told = Some(user.clone());
        }
    }

    /// `item` started (`None`: nothing waits any more), so the hold is over:
    /// `Some` with who was told about it. The items that failed meanwhile get
    /// a strike.
    pub(crate) fn lift(&self, wid: &Id, item: Option<&Id>) -> Option<Option<Id>> {
        let mut state = self.0.lock().unwrap();
        if let Some(item) = item {
            state.strikes.remove(item);
        }
        let hold = state.queues.remove(wid)?;
        if let Some(item) = item {
            for failed in hold.failed.into_iter().filter(|f| f != item) {
                *state.strikes.entry(failed).or_default() += 1;
            }
        }
        Some(hold.told)
    }

    /// `item` settled: how often it failed says nothing any more.
    pub(crate) fn forget(&self, item: &str) {
        self.0.lock().unwrap().strikes.remove(item);
    }

    /// `run` is over. When it was a try that said nothing about the hold, the
    /// workspace whose queue may try another one.
    pub(crate) fn tried(&self, run: &str) -> Option<Id> {
        let mut state = self.0.lock().unwrap();
        let (wid, hold) =
            (state.queues.iter_mut()).find(|(_, hold)| hold.probe.as_deref() == Some(run))?;
        hold.probe = None;
        Some(wid.clone())
    }

    /// Why the workspace's queue is on hold; `None` when it is not (or its
    /// next try is due).
    pub(crate) fn reason(&self, wid: &str) -> Option<String> {
        let state = self.0.lock().unwrap();
        let hold = state.queues.get(wid)?;
        (hold.probe.is_some() || hold.until > Instant::now()).then(|| hold.reason.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(s: &str) -> Id {
        s.into()
    }

    fn away() -> Shared {
        Shared::of(&Error::Upstream("the provider is updating".into())).unwrap()
    }

    /// The next try is due now.
    fn due(holds: &Holds) {
        for hold in holds.0.lock().unwrap().queues.values_mut() {
            hold.until = Instant::now();
        }
    }

    #[test]
    fn only_what_stops_every_start_is_shared() {
        for own in [
            Error::Invalid("no such model".into()),
            Error::Forbidden("who asked may no longer run agents".into()),
            Error::Conflict("the picked folder changed since the item was created".into()),
            Error::NotFound("repository".into()),
            Error::Internal("a bug".into()),
        ] {
            assert_eq!(Shared::of(&own), None, "{own}");
        }
        for shared in [
            Error::Upstream("could not start claude (claude): timed out".into()),
            Error::Invalid("could not start claude (claude): No such file".into()),
            Error::Invalid("structured provider 'claude' is unavailable".into()),
            Error::Internal("could not start codex (codex): Too many open files".into()),
        ] {
            assert!(matches!(Shared::of(&shared), Some(Shared::Away(_))));
        }
        let sweep = Error::Conflict("the daemon is shutting down".into());
        assert_eq!(Shared::of(&sweep), Some(Shared::Sweep));
    }

    #[test]
    fn a_hold_tries_one_item_at_a_time_after_a_growing_delay() {
        let (holds, wid) = (Holds::default(), id("w"));
        assert_eq!(holds.turn(&wid, &id("r1")), Turn::Go);
        let first = holds.met(&wid, &id("a"), &id("r1"), &away());
        assert_eq!(
            first,
            Met::Again {
                after: FIRST_DELAY,
                first: true
            }
        );
        // One that started beside it.
        assert_eq!(holds.met(&wid, &id("b"), &id("r2"), &away()), Met::Held);
        assert_eq!(holds.turn(&wid, &id("r3")), Turn::Wait);
        assert!(holds.reason("w").unwrap().contains("updating"));
        assert_eq!(holds.turn(&id("other"), &id("r3")), Turn::Go);
        let mut last = FIRST_DELAY;
        for n in 0..10 {
            due(&holds);
            let run = id(&format!("try{n}"));
            let Turn::Try(mut failed) = holds.turn(&wid, &run) else {
                panic!("a try is due");
            };
            failed.sort();
            assert_eq!(failed, ["a", "b"]);
            assert_eq!(holds.turn(&wid, &id("beside")), Turn::Wait);
            let Met::Again { after, first } = holds.met(&wid, &id("a"), &run, &away()) else {
                panic!("still away");
            };
            assert!(!first && after >= last && after <= MAX_DELAY);
            last = after;
        }
        assert_eq!(last, MAX_DELAY);
        holds.told(&wid, &id("me"));
        assert_eq!(holds.lift(&wid, Some(&id("a"))), Some(Some(id("me"))));
        assert_eq!(holds.turn(&wid, &id("r4")), Turn::Go);
        assert_eq!(holds.reason("w"), None);
    }

    #[test]
    fn a_try_that_says_nothing_lets_the_next_one_try() {
        let (holds, wid) = (Holds::default(), id("w"));
        holds.met(&wid, &id("a"), &id("r1"), &away());
        due(&holds);
        assert!(matches!(holds.turn(&wid, &id("r2")), Turn::Try(_)));
        assert_eq!(holds.tried("r1"), None);
        assert_eq!(holds.tried("r2"), Some(wid.clone()));
        assert!(matches!(holds.turn(&wid, &id("r3")), Turn::Try(_)));
    }

    #[test]
    fn an_item_that_fails_while_others_start_has_its_own_problem() {
        let (holds, wid) = (Holds::default(), id("w"));
        for n in 0..STRIKES {
            let met = holds.met(&wid, &id("bad"), &id("r"), &away());
            assert!(
                matches!(met, Met::Again { first: true, .. }),
                "{n}: {met:?}"
            );
            holds.lift(&wid, Some(&id("good")));
        }
        // A sweep is never the item's own.
        let sweep = holds.met(&wid, &id("bad"), &id("r"), &Shared::Sweep);
        assert!(matches!(sweep, Met::Again { .. }));
        holds.lift(&wid, None);
        assert_eq!(holds.met(&wid, &id("bad"), &id("r"), &away()), Met::Own);
        assert_eq!(holds.turn(&wid, &id("r")), Turn::Go);
    }
}
