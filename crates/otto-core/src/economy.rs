//! What Otto does to spend fewer tokens on an agent turn: the order of a
//! prompt's parts, when a conversation goes on, how long its cache is kept
//! and how large it may grow. Threads and direct CLI runs both ask here.

use std::time::Duration;

use serde_json::Value;

/// Session meta: how long the provider keeps this session's prompt cache
/// ([`CacheLifetime::word`]).
pub const CACHE_META_KEY: &str = "cache_lifetime";
/// Session meta: the context size, in tokens, at which the agent compacts.
pub const CONTEXT_META_KEY: &str = "context_limit";
/// Session meta: the runtime session this one starts as a copy of.
pub const FORK_META_KEY: &str = "fork_of";
/// Session meta: a hash of the shared start its first prompt carried.
pub const SHARED_META_KEY: &str = "shared_start";

/// A finished conversation goes on up to this context while the provider
/// still has it cached …
pub const WARM_CONTEXT: u64 = 150_000;
/// … and up to this one when all of it has to be sent and cached again.
pub const COLD_CONTEXT: u64 = 60_000;
/// A shared context outside these sizes is not worth a copy: a smaller one
/// saves less than its own calls cost, a larger one weighs on every call.
pub const FORK_CONTEXT: std::ops::RangeInclusive<u64> = 25_000..=150_000;
/// So many agents have to start from a shared context before one is made.
pub const FORK_AGENTS: usize = 3;

/// How an agent works with fewer calls and less text. The same for every role.
pub const TURN_RULES: &str = "Work economically: put independent reads, searches and commands into one message, not one per message. Search first, then read the line ranges you need; read a whole file only when you need all of it, and do not read again what you already have. Economy never means checking less: look at everything your answer depends on.";

/// For an agent that runs builds and tests. What it runs may be evidence, so
/// the command and its exit code stay as they are.
pub const OUTPUT_RULES: &str = "Run a build or test in its quiet form where the tool has one: failures in full and a summary, no line per passed test. While you fix something, run only the affected part; run the whole command once at the end. A command gets no input here: never start one that waits for it, such as a bare `cat` or a prompt. Report every failure with its file and line, also one you did not cause.";

/// How long the provider keeps what a turn sent. Writing the long one costs
/// 1.6 times the short one, so it pays only where calls lie minutes apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CacheLifetime {
    /// Five minutes, renewed by every use.
    Short,
    /// One hour, renewed by every use.
    Long,
}

impl CacheLifetime {
    /// An agent that builds and tests waits longer than five minutes between
    /// calls; one that reads does not.
    pub fn of_turn(runs_builds: bool) -> Self {
        if runs_builds {
            Self::Long
        } else {
            Self::Short
        }
    }

    pub fn word(self) -> &'static str {
        match self {
            Self::Short => "5m",
            Self::Long => "1h",
        }
    }

    pub fn parse(word: &str) -> Option<Self> {
        [Self::Short, Self::Long]
            .into_iter()
            .find(|l| l.word() == word)
    }

    pub fn duration(self) -> Duration {
        Duration::from_secs(match self {
            Self::Short => 5 * 60,
            Self::Long => 60 * 60,
        })
    }

    /// The Claude CLI's switch, as an environment variable.
    pub fn claude_env(self) -> (&'static str, &'static str) {
        match self {
            Self::Short => ("FORCE_PROMPT_CACHING_5M", "1"),
            Self::Long => ("ENABLE_PROMPT_CACHING_1H", "1"),
        }
    }
}

/// For a Claude CLI run of one single call: nothing would ever read the cache
/// it writes, and writing costs more than plain input.
pub const ONE_SHOT_ENV: (&str, &str) = ("DISABLE_PROMPT_CACHING", "1");

/// What a session's meta asks of its provider.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Tuning {
    pub cache: Option<CacheLifetime>,
    pub context_limit: Option<u64>,
    /// The provider's own id of the conversation to start as a copy of.
    pub fork: Option<String>,
}

impl Tuning {
    /// `fork` is resolved by the runtime, which checks whose session it is.
    pub fn of(meta: Option<&Value>) -> Self {
        let get = |key: &str| meta.and_then(|m| m.get(key));
        Self {
            cache: get(CACHE_META_KEY)
                .and_then(Value::as_str)
                .and_then(CacheLifetime::parse),
            context_limit: get(CONTEXT_META_KEY).and_then(Value::as_u64),
            fork: None,
        }
    }
}

/// Whether a finished conversation of `context` tokens, `idle` for so long,
/// is cheaper to go on with than a fresh one. An unknown size starts fresh.
pub fn goes_on(context: Option<u64>, idle: Duration, cache: CacheLifetime) -> bool {
    let limit = if idle < cache.duration() {
        WARM_CONTEXT
    } else {
        COLD_CONTEXT
    };
    context.is_some_and(|c| c > 0 && c <= limit)
}

/// A prompt whose first part is byte for byte the same for all agents of a
/// role, so the provider reads it from its cache for the second one: what is
/// common first, what differs (step, task, paths, ids, times) after it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Prompt {
    shared: String,
    own: String,
}

impl Prompt {
    pub fn new(shared: String, own: String) -> Self {
        Self { shared, own }
    }

    /// `text` whose first `shared` bytes are the common part.
    pub fn split(text: &str, shared: usize) -> Self {
        let (start, own) = text.split_at_checked(shared).unwrap_or(("", text));
        Self::new(start.into(), own.into())
    }

    /// Text without a common part (a follow-up).
    pub fn own(own: String) -> Self {
        Self::new(String::new(), own)
    }

    pub fn push(&mut self, text: &str) {
        self.own.push_str(text);
    }

    pub fn shared(&self) -> &str {
        &self.shared
    }

    /// What is left for a conversation that already holds the common part.
    pub fn rest(&self) -> &str {
        &self.own
    }

    /// A short name for the common part, to tell whether a conversation has it.
    pub fn shared_id(&self) -> String {
        use sha2::{Digest, Sha256};
        let hash = Sha256::digest(self.shared.as_bytes());
        hash.iter().take(8).map(|b| format!("{b:02x}")).collect()
    }

    /// The whole text, and how many bytes of it are the common part.
    pub fn text(&self) -> (String, usize) {
        (format!("{}{}", self.shared, self.own), self.shared.len())
    }

    /// The text for a conversation that began with the common part named
    /// `holds` (`None`: a new one). Only a new one has the part marked: the
    /// mark stays in a conversation, and the provider allows few of them.
    pub fn for_conversation(&self, holds: Option<&str>) -> (String, usize) {
        match holds {
            None => self.text(),
            Some(id) if !self.shared.is_empty() && id == self.shared_id() => {
                (self.own.trim_start().to_string(), 0)
            }
            Some(_) => (self.text().0, 0),
        }
    }
}

impl From<String> for Prompt {
    fn from(own: String) -> Self {
        Self::own(own)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_conversation_goes_on_while_that_is_the_cheaper_way() {
        let (minute, hour) = (Duration::from_secs(60), Duration::from_secs(3600));
        let on = |context, idle| goes_on(context, idle, CacheLifetime::Short);
        assert!(on(Some(WARM_CONTEXT), minute));
        assert!(!on(Some(WARM_CONTEXT + 1), minute));
        // Cold: all of it is written again.
        assert!(!on(Some(WARM_CONTEXT), hour));
        assert!(on(Some(COLD_CONTEXT), hour));
        assert!(goes_on(Some(WARM_CONTEXT), hour / 2, CacheLifetime::Long));
        assert!(!on(None, minute), "an unknown size starts fresh");
        assert!(!on(Some(0), minute));
    }

    #[test]
    fn meta_without_the_fields_asks_for_nothing() {
        assert_eq!(Tuning::of(None), Tuning::default());
        assert_eq!(
            Tuning::of(Some(&json!({"read_only": true}))),
            Tuning::default()
        );
        let meta = json!({"cache_lifetime": "5m", "context_limit": 200_000, "fork_of": "x"});
        let asked = Tuning::of(Some(&meta));
        assert_eq!(asked.cache, Some(CacheLifetime::Short));
        assert_eq!(asked.context_limit, Some(200_000));
        assert_eq!(asked.fork, None, "only the runtime resolves a copy");
    }

    #[test]
    fn the_common_part_comes_first_and_has_one_name() {
        let a = Prompt::new("rules ä".into(), " task 1".into());
        let b = Prompt::new("rules ä".into(), " task 2".into());
        let (text, shared) = a.text();
        assert_eq!(&text[..shared], a.shared());
        assert_eq!(&text[shared..], a.rest());
        assert_eq!(a.shared_id(), b.shared_id());
        assert_ne!(a.shared_id(), Prompt::own("rules ä".into()).shared_id());
        assert_eq!(Prompt::split(&text, shared), a);
        // A conversation that holds the common part is not sent it again.
        let held = a.shared_id();
        assert_eq!(b.for_conversation(Some(&held)), ("task 2".into(), 0));
        assert_eq!(b.for_conversation(Some("other")), (b.text().0, 0));
        assert_eq!(b.for_conversation(None), b.text());
    }
}
