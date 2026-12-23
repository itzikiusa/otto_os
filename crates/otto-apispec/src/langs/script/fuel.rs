//! How long the readers follow the code of a repository.
//!
//! Every statement of a file and every handler is an entry with an amount of
//! its own, and a call inside it can never use up all that is left. So code
//! that runs for long costs what it would have given, never the rest.

use std::cell::Cell;
use std::collections::BTreeSet;

/// Steps of one statement of a file, counted again from every route, router or
/// application it makes.
const ENTRY_STEPS: u64 = 100_000;
/// Steps of one handler with everything it calls.
const HANDLER_STEPS: u64 = 60_000;
/// Steps for all files together, and for all handlers together; after that each
/// one gets only a few.
const ALL_STEPS: u64 = 1_500_000;
const FEW_STEPS: u64 = 3_000;
const FEW_FOR_HANDLER: u64 = 8_000;
/// Steps of a call that a handler makes without the request: it can only
/// answer or fail.
const SIDE_STEPS: u64 = 5_000;
/// Steps for what is evaluated outside of any statement.
const REST_STEPS: u64 = 3_000_000;

pub(crate) struct Fuel {
    left: Cell<u64>,
    /// Steps taken so far in statements of files.
    spent: Cell<u64>,
    /// And in handlers.
    followed: Cell<u64>,
    /// How often something was registered.
    found: Cell<u64>,
    /// An amount came to its end.
    cut: Cell<bool>,
}

impl Default for Fuel {
    fn default() -> Self {
        Self {
            left: Cell::new(REST_STEPS),
            spent: Cell::new(0),
            followed: Cell::new(0),
            found: Cell::new(0),
            cut: Cell::new(false),
        }
    }
}

impl Fuel {
    /// Take one step, if there is one.
    pub fn take(&self) -> bool {
        let left = self.left.get();
        if left == 0 {
            self.cut.set(true);
            return false;
        }
        self.left.set(left - 1);
        self.spent.set(self.spent.get() + 1);
        true
    }

    pub fn spent(&self) -> u64 {
        self.spent.get()
    }

    /// A route, a router or an application came out of the code.
    pub fn found(&self) {
        self.found.set(self.found.get() + 1);
        self.left.set(self.left.get().max(ENTRY_STEPS));
    }

    fn with<T>(&self, amount: u64, work: impl FnOnce() -> T) -> (T, bool) {
        let left = self.left.replace(amount);
        let cut = self.cut.replace(false);
        let out = work();
        self.left.set(left);
        (out, self.cut.replace(cut))
    }

    /// Run one statement of a file. Tells also whether something in it was cut.
    pub fn statement<T>(&self, work: impl FnOnce() -> T) -> (T, bool) {
        let amount = if self.spent.get() < ALL_STEPS {
            ENTRY_STEPS
        } else {
            FEW_STEPS
        };
        self.with(amount, work)
    }

    /// Follow one handler.
    pub fn handler<T>(&self, work: impl FnOnce() -> T) -> (T, bool) {
        let spent = self.spent.get();
        let amount = if self.followed.get() < ALL_STEPS {
            HANDLER_STEPS
        } else {
            FEW_FOR_HANDLER
        };
        let out = self.with(amount, work);
        // Handlers have nothing to do with what is left for the files.
        self.followed
            .set(self.followed.get() + (self.spent.get() - spent));
        self.spent.set(spent);
        out
    }

    /// Go on with the same amount, and tell whether something was cut.
    pub fn watched<T>(&self, work: impl FnOnce() -> T) -> (T, bool) {
        let before = self.cut.replace(false);
        let out = work();
        let cut = self.cut.get();
        self.cut.set(before || cut);
        (out, cut)
    }

    /// Run a call that does not have the request. Where it is cut, nothing of
    /// the request is lost. Tells whether it is cut each time it is made, and
    /// whether that is only for lack of what the handler has left.
    pub fn aside<T>(&self, work: impl FnOnce() -> T) -> (T, bool, bool) {
        let (left, spent) = (self.left.get(), self.spent.get());
        let amount = left - left / 4;
        self.left.set(amount.min(SIDE_STEPS));
        let before = self.cut.replace(false);
        let out = work();
        let cut = self.cut.replace(before);
        self.left.set(left.saturating_sub(self.spent.get() - spent));
        (out, cut, cut && amount < SIDE_STEPS)
    }

    /// Run a call or a loop, which may use three quarters of what is left.
    /// Tells also whether that was not enough.
    pub fn part<T>(&self, work: impl FnOnce() -> T) -> (T, bool) {
        let left = self.left.get();
        let (spent, found) = (self.spent.get(), self.found.get());
        self.left.set(left - left / 4);
        let out = work();
        let ended = self.left.get() == 0;
        if self.found.get() == found {
            self.left.set(left.saturating_sub(self.spent.get() - spent));
        } else {
            // What led to a route goes on from there.
            self.left.set(self.left.get().max(left / 4));
        }
        (out, ended)
    }
}

/// The remark when a call without the request was cut.
pub(crate) const SIDE_CUT: &str =
    "Some code that handlers call runs longer than the reader follows it; errors that come from there may be missing.";

/// The remark on statements that were not followed to their end.
pub(crate) fn told(places: &BTreeSet<(String, u32)>) -> String {
    let mut out: Vec<String> = places
        .iter()
        .take(10)
        .map(|(rel, line)| format!("{rel}:{line}"))
        .collect();
    if places.len() > 10 {
        out.push(format!("{} more", places.len() - 10));
    }
    format!(
        "This code runs longer than the reader follows it: {}.",
        out.join(", ")
    )
}
