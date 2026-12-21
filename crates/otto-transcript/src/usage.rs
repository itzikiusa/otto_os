//! Pure parsing core for the background usage tailer.
//!
//! The daemon's `otto_usage::UsageEngine` records *real* token usage by tailing
//! the transcript files the agent CLIs write to disk. This module holds the
//! provider-specific line parsers and the on-disk byte-offset cursor store. It
//! is deliberately free of any I/O orchestration (that lives in the tailer driver,
//! `otto-usage/src/tailer/driver.rs`) so the parsing logic can be unit-tested against
//! the exact JSON shapes the CLIs emit.
//!
//! Extracted from `otto-usage` (which re-exports every item under its old
//! paths) so the conversation view and the usage store read one parser. The
//! serialized shapes of `<data_dir>/usage_tailer.json` ([`CursorStore`]),
//! `usage_tailer_seen.json` ([`SeenKeys`]) and `usage_tailer_codex_totals.json`
//! ([`CodexCounterStore`]) are FROZEN — `tests/usage_formats.rs` loads a
//! checked-in copy of each, so the daemon neither double-counts nor rebuilds
//! after this move.
//!
//! On-disk formats (see `.git/sdd/usage-formats-research.md` for the full
//! research):
//!   * **Claude Code** — `~/.claude/projects/<enc_cwd>/<session-uuid>.jsonl`.
//!     Usage on `type=="assistant"` lines at `message.usage.*`, model at
//!     `message.model`. Per-turn (one line per API call). Append-only.
//!   * **Codex** — `~/.codex/sessions/YYYY/MM/DD/rollout-<ts>-<uuid>.jsonl`.
//!     Usage on `type=="event_msg"` + `payload.type=="token_count"` lines, read
//!     from cumulative `payload.info.total_token_usage` or a
//!     `token_usage_record`'s `thread_token_usage` and differenced by a
//!     persisted per-session counter store. Codex's `input_tokens` is
//!     cache-inclusive, so we subtract `cached_input_tokens` to keep `input`
//!     disjoint from `cache_read`. Model/session id come from `session_meta`.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Token counts parsed from a single transcript line, normalized across
/// providers and ready to be turned into an `otto_usage::UsageEvent`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ParsedUsage {
    pub model: String,
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

/// Fields lifted from a Codex `session_meta` line (the first line of a rollout
/// file). Both fields are best-effort: the rollout JSONL does not always carry a
/// model, and the cwd shape can vary, so callers must tolerate `None`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CodexMeta {
    /// The explicit spawn edge in a subagent rollout. An absent edge is
    /// different from a pre-attribution checkpoint that never looked for one.
    #[serde(default)]
    pub parent_thread_id: Option<String>,
    #[serde(default)]
    pub lineage_checked: bool,
    pub session_id: Option<String>,
    pub cwd: Option<String>,
    pub model: Option<String>,
}

/// A parsed Claude Code assistant line: normalized usage plus the identity
/// needed to count each API response exactly once.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ClaudeLine {
    pub usage: ParsedUsage,
    /// `message.id` (+ `requestId` when present). One API response is written
    /// as *multiple* transcript lines — one per content block, each repeating
    /// the same `message.usage` — and resumed sessions replay prior lines into
    /// a new file. Billing happens once per response, so usage must be counted
    /// once per key. `None` when the line carries no `message.id` (count it —
    /// there is nothing to collide with).
    pub dedup_key: Option<String>,
    /// The line's own `timestamp` (RFC3339), the true time of the API call.
    pub timestamp: Option<String>,
    /// The part of `usage.cache_write` written with the 1-hour TTL
    /// (`cache_creation.ephemeral_1h_input_tokens`), priced at 2× input.
    #[serde(default)]
    pub cache_write_1h: u64,
    /// `message.stop_reason` is set — this line carries the response's FINAL
    /// usage. While a response streams, Claude Code writes earlier lines with
    /// `stop_reason: null` and a *partial* `output_tokens` (seen on subagent
    /// transcripts: 5 → 141, 7 → 300); see [`ResponseFolder`].
    pub complete: bool,
}

/// Parse a single Claude Code transcript line.
///
/// Returns `Some` only for `type=="assistant"` lines that carry a
/// `message.usage` object. Missing token fields default to 0; non-assistant
/// lines, lines without usage, and parse failures all yield `None`.
///
/// Hot path (the one-time history rebuild runs it over every line of ~2 GB of
/// transcripts): a substring prefilter rejects the ~85 % of lines that are not
/// assistant usage lines without touching serde, and the rest deserialize into
/// a typed, borrowed struct — unknown fields (the bulky `content`) are skipped
/// instead of being built into a `serde_json::Value` DOM.
pub fn parse_claude_line(line: &str) -> Option<ClaudeLine> {
    let line = line.trim();
    if line.is_empty() || !line.contains("\"usage\"") || !line.contains("\"assistant\"") {
        return None;
    }
    let v: ClaudeWire<'_> = serde_json::from_str(line).ok()?;
    if v.kind.as_deref() != Some("assistant") {
        return None;
    }
    let message = v.message?;
    let usage = message.usage?;
    let dedup_key = message.id.as_deref().map(|mid| {
        let rid = v.request_id.as_deref().unwrap_or_default();
        format!("{mid}:{rid}")
    });
    Some(ClaudeLine {
        usage: ParsedUsage {
            model: message.model.map(|m| m.into_owned()).unwrap_or_default(),
            input: usage.input_tokens.0,
            output: usage.output_tokens.0,
            cache_read: usage.cache_read_input_tokens.0,
            cache_write: usage.cache_creation_input_tokens.0,
        },
        dedup_key,
        timestamp: v.timestamp.map(|t| t.into_owned()),
        cache_write_1h: usage
            .cache_creation
            .as_ref()
            .and_then(|c| c.get("ephemeral_1h_input_tokens")?.as_u64())
            .unwrap_or(0),
        complete: message.stop_reason.is_some(),
    })
}

/// The fields of a Claude transcript line the usage parser reads. Strings are
/// `Cow` so plain values borrow from the line and escaped ones still parse.
/// A field of an unexpected JSON type reads as absent (a non-string `type`,
/// `model`, …) rather than failing the line — as the old DOM lookups did.
#[derive(Deserialize)]
struct ClaudeWire<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "lenient_str")]
    kind: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow)]
    message: Option<ClaudeWireMessage<'a>>,
    #[serde(
        rename = "requestId",
        default,
        borrow,
        deserialize_with = "lenient_str"
    )]
    request_id: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "lenient_str")]
    timestamp: Option<std::borrow::Cow<'a, str>>,
}

#[derive(Deserialize)]
struct ClaudeWireMessage<'a> {
    #[serde(default, borrow, deserialize_with = "lenient_str")]
    id: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "lenient_str")]
    model: Option<std::borrow::Cow<'a, str>>,
    /// `Some` for any non-null value (the response's final line).
    #[serde(default)]
    stop_reason: Option<serde::de::IgnoredAny>,
    #[serde(default)]
    usage: Option<ClaudeWireUsage>,
}

#[derive(Deserialize)]
struct ClaudeWireUsage {
    #[serde(default)]
    input_tokens: LenientU64,
    #[serde(default)]
    output_tokens: LenientU64,
    #[serde(default)]
    cache_read_input_tokens: LenientU64,
    #[serde(default)]
    cache_creation_input_tokens: LenientU64,
    /// The TTL split of `cache_creation_input_tokens` (any JSON: lenient).
    #[serde(default)]
    cache_creation: Option<serde_json::Value>,
}

/// A token count: any non-`u64` JSON value (null, float, string, object…)
/// reads as 0, matching the old `Value::as_u64().unwrap_or(0)`.
#[derive(Default)]
struct LenientU64(u64);

impl<'de> Deserialize<'de> for LenientU64 {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        struct V;
        impl<'de> serde::de::Visitor<'de> for V {
            type Value = LenientU64;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("any JSON value")
            }
            fn visit_u64<E>(self, v: u64) -> Result<LenientU64, E> {
                Ok(LenientU64(v))
            }
            fn visit_i64<E>(self, v: i64) -> Result<LenientU64, E> {
                Ok(LenientU64(u64::try_from(v).unwrap_or(0)))
            }
            fn visit_f64<E>(self, _: f64) -> Result<LenientU64, E> {
                Ok(LenientU64(0))
            }
            fn visit_bool<E>(self, _: bool) -> Result<LenientU64, E> {
                Ok(LenientU64(0))
            }
            fn visit_str<E>(self, _: &str) -> Result<LenientU64, E> {
                Ok(LenientU64(0))
            }
            fn visit_unit<E>(self) -> Result<LenientU64, E> {
                Ok(LenientU64(0))
            }
            fn visit_none<E>(self) -> Result<LenientU64, E> {
                Ok(LenientU64(0))
            }
            fn visit_some<D2: serde::Deserializer<'de>>(
                self,
                d: D2,
            ) -> Result<LenientU64, D2::Error> {
                LenientU64::deserialize(d)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<LenientU64, A::Error> {
                while a.next_element::<serde::de::IgnoredAny>()?.is_some() {}
                Ok(LenientU64(0))
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                mut a: A,
            ) -> Result<LenientU64, A::Error> {
                while a
                    .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                    .is_some()
                {}
                Ok(LenientU64(0))
            }
        }
        d.deserialize_any(V)
    }
}

/// A string field that reads as `None` when absent or of any other JSON type.
/// Uses a direct streaming `Visitor` (no `#[serde(untagged)]` buffering).
fn lenient_str<'de: 'a, 'a, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<std::borrow::Cow<'a, str>>, D::Error> {
    struct V;
    impl<'de> serde::de::Visitor<'de> for V {
        type Value = Option<std::borrow::Cow<'de, str>>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("optional string")
        }
        fn visit_borrowed_str<E>(self, v: &'de str) -> Result<Self::Value, E> {
            Ok(Some(std::borrow::Cow::Borrowed(v)))
        }
        fn visit_str<E>(self, v: &str) -> Result<Self::Value, E> {
            Ok(Some(std::borrow::Cow::Owned(v.to_owned())))
        }
        fn visit_string<E>(self, v: String) -> Result<Self::Value, E> {
            Ok(Some(std::borrow::Cow::Owned(v)))
        }
        fn visit_unit<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<Self::Value, D2::Error> {
            lenient_str(d)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Self::Value, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(
            self,
            mut map: A,
        ) -> Result<Self::Value, A::Error> {
            while map
                .next_entry::<serde::de::IgnoredAny, serde::de::IgnoredAny>()?
                .is_some()
            {}
            Ok(None)
        }
    }
    d.deserialize_any(V)
}

/// A Claude response held back until its usage is final (see
/// [`ResponseFolder`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HeldResponse {
    pub key: String,
    /// Field-wise max of every line of the response seen so far.
    pub line: ClaudeLine,
    /// Byte offset of the response's FIRST line in its file. The tailer never
    /// persists a cursor past it while the response is held, so a restart
    /// re-reads (and re-holds) the response instead of losing it.
    pub start_offset: u64,
}

/// Folds the several transcript lines of one Claude API response into ONE
/// usage record carrying the response's FINAL counts.
///
/// Claude Code writes a response as several lines sharing `message.id` +
/// `requestId`. Lines written while the response is still streaming carry a
/// partial `output_tokens` (and `stop_reason: null`); the last line carries
/// the final count. Counting the first sighting of a key (the old behaviour)
/// under-counted output ~3× on subagent-heavy days. The folder instead:
///
///   * holds the newest response per file, merging lines field-wise (max);
///   * releases it — counts it once, marks the key seen — when a line with a
///     `stop_reason` arrives, when the next response starts, or when the
///     caller sees the file go idle ([`Self::release`]);
///   * remembers the released usage of recent keys, so a line that still
///     arrives later with bigger counts (a response straddling an idle
///     release) emits a positive **correction** delta instead of being lost.
///
/// Corrections are delta rows with the same key timestamp, so summing rows
/// still yields the response's final usage.
/// One remembered response in [`ResponseFolder`]: counted usage, first
/// timestamp, and a monotonic sequence number replacing the legacy monolithic
/// `order` array in journal checkpoints.
#[derive(Debug, Clone)]
struct RememberedResponse {
    usage: ParsedUsage,
    timestamp: Option<String>,
    seq: u64,
}

impl Serialize for RememberedResponse {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        (&self.usage, &self.timestamp, self.seq).serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RememberedResponse {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Wire {
            WithSeq(ParsedUsage, Option<String>, u64),
            Legacy(ParsedUsage, Option<String>),
        }
        Ok(match Wire::deserialize(deserializer)? {
            Wire::WithSeq(usage, timestamp, seq) => Self {
                usage,
                timestamp,
                seq,
            },
            Wire::Legacy(usage, timestamp) => Self {
                usage,
                timestamp,
                seq: 0,
            },
        })
    }
}

#[derive(Debug)]
pub struct ResponseFolder {
    cap: usize,
    recent: HashMap<String, RememberedResponse>,
    order: std::collections::VecDeque<String>,
    next_seq: u64,
    dirty_keys: std::collections::HashSet<String>,
    removed_keys: std::collections::HashSet<String>,
    /// True after loading a legacy checkpoint that carried a monolithic
    /// `["folder","order"]` row so the next incremental commit deletes it.
    legacy_order_present: bool,
}

impl Serialize for ResponseFolder {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        #[derive(Serialize)]
        struct Wire<'a> {
            cap: usize,
            recent: &'a HashMap<String, RememberedResponse>,
        }
        Wire {
            cap: self.cap,
            recent: &self.recent,
        }
        .serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ResponseFolder {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Wire {
            cap: usize,
            recent: HashMap<String, RememberedResponse>,
            #[serde(default)]
            order: Vec<String>,
        }
        let mut wire = Wire::deserialize(deserializer)?;
        let cap = wire.cap.max(1);
        let legacy_order_present = !wire.order.is_empty();
        let mut order = std::collections::VecDeque::with_capacity(wire.recent.len());
        let mut next_seq = 0u64;
        if legacy_order_present {
            let mut seen = std::collections::HashSet::with_capacity(wire.recent.len());
            for key in wire.order {
                if let Some(entry) = wire.recent.get_mut(&key) {
                    if seen.insert(key.clone()) {
                        next_seq += 1;
                        if entry.seq == 0 {
                            entry.seq = next_seq;
                        } else {
                            next_seq = next_seq.max(entry.seq);
                        }
                        order.push_back(key);
                    }
                }
            }
            // Any recent key absent from legacy `order` still enters the queue.
            let mut extras: Vec<String> = wire
                .recent
                .keys()
                .filter(|k| !seen.contains(*k))
                .cloned()
                .collect();
            extras.sort();
            for key in extras {
                if let Some(entry) = wire.recent.get_mut(&key) {
                    next_seq += 1;
                    if entry.seq == 0 {
                        entry.seq = next_seq;
                    } else {
                        next_seq = next_seq.max(entry.seq);
                    }
                    order.push_back(key);
                }
            }
        } else {
            let mut keyed: Vec<(u64, String)> = wire
                .recent
                .iter()
                .map(|(k, v)| (v.seq, k.clone()))
                .collect();
            keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            for (seq, key) in keyed {
                next_seq = next_seq.max(seq);
                order.push_back(key);
            }
        }
        while order.len() > cap {
            if let Some(old) = order.pop_front() {
                wire.recent.remove(&old);
            }
        }
        Ok(Self {
            cap,
            recent: wire.recent,
            order,
            next_seq,
            dirty_keys: std::collections::HashSet::new(),
            removed_keys: std::collections::HashSet::new(),
            legacy_order_present,
        })
    }
}

impl ResponseFolder {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(1),
            recent: HashMap::new(),
            order: std::collections::VecDeque::new(),
            next_seq: 0,
            dirty_keys: std::collections::HashSet::new(),
            removed_keys: std::collections::HashSet::new(),
            legacy_order_present: false,
        }
    }

    pub fn cap(&self) -> usize {
        self.cap
    }

    pub fn is_dirty(&self) -> bool {
        !self.dirty_keys.is_empty() || !self.removed_keys.is_empty() || self.legacy_order_present
    }

    /// Incremental journal edits for [`ResponseFolder`]: returns
    /// `(clear_legacy_order, entries)` where each entry is `(key, Some(value))`
    /// for mutated keys or `(key, None)` for evicted keys.
    pub fn dirty_checkpoint_entries(&self) -> (bool, Vec<(&str, Option<Value>)>) {
        let mut out = Vec::with_capacity(self.dirty_keys.len() + self.removed_keys.len());
        for k in &self.dirty_keys {
            if let Some(entry) = self.recent.get(k) {
                out.push((k.as_str(), Some(serde_json::json!(entry))));
            }
        }
        for k in &self.removed_keys {
            out.push((k.as_str(), None));
        }
        (self.legacy_order_present, out)
    }

    pub fn checkpoint_committed(&mut self) {
        self.dirty_keys.clear();
        self.removed_keys.clear();
        self.legacy_order_present = false;
    }

    /// Feed one parsed line found at byte `offset` of the file whose held
    /// response is `held`. Records to count are appended to `out` (a full
    /// response, a key-less line, or a correction delta).
    pub fn push(
        &mut self,
        held: &mut Option<HeldResponse>,
        line: ClaudeLine,
        offset: u64,
        seen: &mut SeenKeys,
        out: &mut Vec<ClaudeLine>,
    ) {
        let Some(key) = line.dedup_key.clone() else {
            // Nothing to collide with — count as-is.
            out.push(line);
            return;
        };
        if let Some(h) = held.as_mut() {
            if h.key == key {
                merge_max(&mut h.line, &line);
                if line.complete {
                    self.release(held, seen, out);
                }
                return;
            }
            // A new response started: the held one is done.
            self.release(held, seen, out);
        }
        if seen.contains(&key) {
            self.correct(&key, &line, out);
            return;
        }
        let complete = line.complete;
        *held = Some(HeldResponse {
            key,
            line,
            start_offset: offset,
        });
        if complete {
            self.release(held, seen, out);
        }
    }

    /// Count the held response (if any) with its best-known usage.
    pub fn release(
        &mut self,
        held: &mut Option<HeldResponse>,
        seen: &mut SeenKeys,
        out: &mut Vec<ClaudeLine>,
    ) {
        let Some(h) = held.take() else { return };
        if !seen.insert(&h.key) {
            // Counted meanwhile (e.g. the same response replayed into another
            // file and released there first): only a correction can apply.
            self.correct(&h.key, &h.line, out);
            return;
        }
        self.remember(&h.key, &h.line);
        out.push(h.line);
    }

    /// Remember `line` as the counted usage of `key` (used after a bulk
    /// rebuild, so in-flight responses can still be corrected).
    pub fn remember(&mut self, key: &str, line: &ClaudeLine) {
        self.next_seq += 1;
        let seq = self.next_seq;
        let entry = RememberedResponse {
            usage: line.usage.clone(),
            timestamp: line.timestamp.clone(),
            seq,
        };
        if self.recent.insert(key.to_string(), entry).is_none() {
            self.order.push_back(key.to_string());
            while self.order.len() > self.cap {
                if let Some(old) = self.order.pop_front() {
                    self.recent.remove(&old);
                    self.dirty_keys.remove(&old);
                    self.removed_keys.insert(old);
                }
            }
        }
        self.removed_keys.remove(key);
        self.dirty_keys.insert(key.to_string());
    }

    /// Emit the positive difference between `line` and what was counted for
    /// `key`, if it is still remembered and anything grew.
    fn correct(&mut self, key: &str, line: &ClaudeLine, out: &mut Vec<ClaudeLine>) {
        let Some(entry) = self.recent.get_mut(key) else {
            return; // long-gone key: a resume replay — already counted
        };
        let counted = &mut entry.usage;
        let ts = &entry.timestamp;
        let u = &line.usage;
        let delta = ParsedUsage {
            model: if u.model.is_empty() {
                counted.model.clone()
            } else {
                u.model.clone()
            },
            input: u.input.saturating_sub(counted.input),
            output: u.output.saturating_sub(counted.output),
            cache_read: u.cache_read.saturating_sub(counted.cache_read),
            cache_write: u.cache_write.saturating_sub(counted.cache_write),
        };
        if delta.input + delta.output + delta.cache_read + delta.cache_write == 0 {
            return;
        }
        counted.input = counted.input.max(u.input);
        counted.output = counted.output.max(u.output);
        counted.cache_read = counted.cache_read.max(u.cache_read);
        counted.cache_write = counted.cache_write.max(u.cache_write);
        let ts_out = ts.clone().or_else(|| line.timestamp.clone());
        self.dirty_keys.insert(key.to_string());
        out.push(ClaudeLine {
            cache_write_1h: line.cache_write_1h.min(delta.cache_write),
            usage: delta,
            dedup_key: Some(key.to_string()),
            timestamp: ts_out,
            complete: true,
        });
    }
}

/// Merge `b` into `a`: every token bucket takes the max (the counts only grow
/// while a response streams), a non-empty model wins, the first timestamp is
/// kept (the true start of the call).
pub fn merge_max(a: &mut ClaudeLine, b: &ClaudeLine) {
    a.usage.input = a.usage.input.max(b.usage.input);
    a.usage.output = a.usage.output.max(b.usage.output);
    a.usage.cache_read = a.usage.cache_read.max(b.usage.cache_read);
    a.usage.cache_write = a.usage.cache_write.max(b.usage.cache_write);
    a.cache_write_1h = a.cache_write_1h.max(b.cache_write_1h);
    if a.usage.model.is_empty() {
        a.usage.model = b.usage.model.clone();
    }
    if a.timestamp.is_none() {
        a.timestamp = b.timestamp.clone();
    }
    a.complete |= b.complete;
}

/// Parse a single Codex rollout transcript line.
///
/// Reads cumulative counts from `token_count` or `token_usage_record`;
/// callers must pass snapshots through
/// [`CodexCounterStore`] before recording them. `reasoning_output_tokens` is a
/// subset of `output_tokens`, so it is deliberately not added again. Codex has
/// no cache-creation concept, so `cache_write` is always 0.
///
/// Codex's `input_tokens` is **cache-inclusive** — it counts uncached *and*
/// cached prompt tokens (`total_tokens == input_tokens + output_tokens`,
/// `cached_input_tokens ⊆ input_tokens`). Claude's `input_tokens` instead
/// *excludes* cache, so its buckets are disjoint. We normalize codex to Claude's
/// convention by subtracting the cached portion, so `input` means uncached
/// prompt tokens for both providers. Without this, the shared
/// `input + output + cache_read + cache_write` total (and the per-token cost,
/// which prices `input` at the base rate and `cache_read` at ~0.1×) counts the
/// cached tokens twice — nearly doubling codex, which is overwhelmingly cache.
/// A single-pass parsed Codex rollout record carrying model change, timestamp,
/// and/or cumulative usage without building a `serde_json::Value` DOM on
/// unrelated lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodexRecord {
    /// Optional size of the last individual turn. This is a subset of the
    /// cumulative total, for detecting incomplete imports only.
    pub last_tokens: Option<u64>,
    pub model: Option<String>,
    pub timestamp: Option<String>,
    pub usage: Option<ParsedUsage>,
}

fn lenient_map<'de, T, D>(d: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    struct V<T>(std::marker::PhantomData<T>);
    impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for V<T> {
        type Value = Option<T>;
        fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
            f.write_str("optional map")
        }
        fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Option<T>, A::Error> {
            T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(Some)
        }
        fn visit_unit<E>(self) -> Result<Option<T>, E> {
            Ok(None)
        }
        fn visit_none<E>(self) -> Result<Option<T>, E> {
            Ok(None)
        }
        fn visit_some<D2: serde::Deserializer<'de>>(self, d: D2) -> Result<Option<T>, D2::Error> {
            lenient_map(d)
        }
        fn visit_bool<E>(self, _: bool) -> Result<Option<T>, E> {
            Ok(None)
        }
        fn visit_i64<E>(self, _: i64) -> Result<Option<T>, E> {
            Ok(None)
        }
        fn visit_u64<E>(self, _: u64) -> Result<Option<T>, E> {
            Ok(None)
        }
        fn visit_f64<E>(self, _: f64) -> Result<Option<T>, E> {
            Ok(None)
        }
        fn visit_str<E>(self, _: &str) -> Result<Option<T>, E> {
            Ok(None)
        }
        fn visit_seq<A: serde::de::SeqAccess<'de>>(
            self,
            mut seq: A,
        ) -> Result<Option<T>, A::Error> {
            while seq.next_element::<serde::de::IgnoredAny>()?.is_some() {}
            Ok(None)
        }
    }
    d.deserialize_any(V(std::marker::PhantomData))
}

#[derive(Deserialize)]
struct CodexWire<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "lenient_str")]
    kind: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "lenient_str")]
    timestamp: Option<std::borrow::Cow<'a, str>>,
    #[serde(default, borrow, deserialize_with = "lenient_map")]
    payload: Option<CodexWirePayload<'a>>,
}

#[derive(Deserialize)]
struct CodexWirePayload<'a> {
    #[serde(rename = "type", default, borrow, deserialize_with = "lenient_str")]
    kind: Option<std::borrow::Cow<'a, str>>,
    #[serde(default)]
    model: Option<Value>,
    #[serde(default, deserialize_with = "lenient_map")]
    info: Option<CodexWireInfo>,
    #[serde(default, deserialize_with = "lenient_map")]
    thread_token_usage: Option<CodexWireTotal>,
}

#[derive(Deserialize)]
struct CodexWireInfo {
    #[serde(default, deserialize_with = "lenient_map")]
    last_token_usage: Option<CodexLastTurn>,
    #[serde(default, deserialize_with = "lenient_map")]
    total_token_usage: Option<CodexWireTotal>,
}

#[derive(Deserialize)]
struct CodexLastTurn {
    // Invalid/missing last-turn evidence must never hide a valid total.
    input_tokens: Option<Value>,
    output_tokens: Option<Value>,
}

#[derive(Deserialize)]
struct CodexWireTotal {
    #[serde(default)]
    input_tokens: LenientU64,
    #[serde(default)]
    output_tokens: LenientU64,
    #[serde(default)]
    cached_input_tokens: LenientU64,
}

struct CodexFinders {
    type_key: memchr::memmem::Finder<'static>,
    event_msg: memchr::memmem::Finder<'static>,
    token_count: memchr::memmem::Finder<'static>,
    token_usage_record: memchr::memmem::Finder<'static>,
    turn_context: memchr::memmem::Finder<'static>,
    session_meta: memchr::memmem::Finder<'static>,
    payload_key: memchr::memmem::Finder<'static>,
}

fn codex_finders() -> &'static CodexFinders {
    static F: std::sync::OnceLock<CodexFinders> = std::sync::OnceLock::new();
    F.get_or_init(|| CodexFinders {
        type_key: memchr::memmem::Finder::new(b"\"type\""),
        event_msg: memchr::memmem::Finder::new(b"\"event_msg\""),
        token_count: memchr::memmem::Finder::new(b"\"token_count\""),
        token_usage_record: memchr::memmem::Finder::new(b"\"token_usage_record\""),
        turn_context: memchr::memmem::Finder::new(b"\"turn_context\""),
        session_meta: memchr::memmem::Finder::new(b"\"session_meta\""),
        payload_key: memchr::memmem::Finder::new(b"\"payload\""),
    })
}

/// Fast header-scoped substring check for Codex rollout lines. Real rollouts
/// place `"type":"..."` within the first ~100 bytes; checking at most 512 bytes
/// rejects bulky `response_item` / `function_call_output` lines in nanoseconds
/// without scanning multi-hundred-KB bodies. Falls back to the full slice only
/// if `"type"` itself did not appear in the header.
#[inline]
fn codex_header_slice<'a>(bytes: &'a [u8], f: &CodexFinders) -> &'a [u8] {
    if bytes.len() <= 512 {
        return bytes;
    }
    let head = &bytes[..512];
    if f.type_key.find(head).is_some() {
        head
    } else {
        bytes
    }
}

/// Single-pass, header-prefiltered Codex rollout record parser.
///
/// Rejects ~87 % of rollout lines (bulky `function_call_output`, `response_item`,
/// `reasoning`, `agent_message`) by inspecting at most the first 512 bytes
/// before touching `serde_json`, and parses matching `token_count`,
/// `turn_context`, and `session_meta` lines ONCE into a borrowed typed struct
/// with zero intermediate `Value`/`Content` DOM allocation.
pub fn parse_codex_record(line: &str) -> Option<CodexRecord> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let f = codex_finders();
    let bytes = line.as_bytes();
    let head = codex_header_slice(bytes, f);
    let maybe_event = f.event_msg.find(head).is_some();
    let maybe_usage = maybe_event && f.token_count.find(head).is_some();
    let maybe_model = !maybe_event
        && (f.turn_context.find(head).is_some() || f.session_meta.find(head).is_some());
    // Fallback when `event_msg` is in head but `"token_count"` appears past 512 B.
    let maybe_usage = maybe_usage
        || (maybe_event
            && head.len() < bytes.len()
            && f.payload_key.find(head).is_none()
            && f.token_count.find(bytes).is_some());
    if !maybe_usage && !maybe_model && f.token_usage_record.find(head).is_none() {
        return None;
    }
    let wire: CodexWire<'_> = serde_json::from_str(line).ok()?;
    let kind = wire.kind.as_deref()?;
    let payload = wire.payload?;
    let model = if matches!(kind, "turn_context" | "session_meta") {
        payload.model.as_ref().and_then(crate::codex::model_name)
    } else {
        None
    };
    // These can occur in pairs or the rollout can end after the first
    // snapshot. Only thread totals can share the persistent delta counter.
    let mut last_tokens = None;
    let total = match kind {
        "event_msg" if payload.kind.as_deref() == Some("token_count") => {
            let info = payload.info?;
            last_tokens = info.last_token_usage.and_then(|last| {
                last.input_tokens?
                    .as_u64()?
                    .checked_add(last.output_tokens?.as_u64()?)
            });
            info.total_token_usage
        }
        "token_usage_record" => payload.thread_token_usage,
        _ => None,
    };
    let usage = total.map(|total| ParsedUsage {
        model: "codex".to_string(),
        input: total
            .input_tokens
            .0
            .saturating_sub(total.cached_input_tokens.0),
        output: total.output_tokens.0,
        cache_read: total.cached_input_tokens.0,
        cache_write: 0,
    });
    if model.is_none() && usage.is_none() {
        return None;
    }
    Some(CodexRecord {
        last_tokens,
        model,
        usage,
        timestamp: wire.timestamp.map(|t| t.into_owned()),
    })
}

/// Fast prefiltered extractor for model-only scans (`read_codex_model`): skips
/// even `token_count` lines without touching JSON.
pub fn parse_codex_model_line(line: &str) -> Option<String> {
    let line = line.trim();
    if line.is_empty() {
        return None;
    }
    let f = codex_finders();
    let head = codex_header_slice(line.as_bytes(), f);
    if f.turn_context.find(head).is_none() && f.session_meta.find(head).is_none() {
        return None;
    }
    let wire: CodexWire<'_> = serde_json::from_str(line).ok()?;
    if !matches!(wire.kind.as_deref(), Some("turn_context" | "session_meta")) {
        return None;
    }
    wire.payload?
        .model
        .as_ref()
        .and_then(crate::codex::model_name)
}

pub fn parse_codex_line(line: &str, fallback_model: &str) -> Option<ParsedUsage> {
    let mut usage = parse_codex_record(line)?.usage?;
    usage.model = fallback_model.to_string();
    Some(usage)
}

/// Parse a Codex `session_meta` line, extracting the working directory and (if
/// present) the model. Returns `None` for any other line type or a parse
/// failure. The cwd and model live under the `payload` object on a
/// `session_meta` line; both are looked up defensively (a few top-level
/// fallbacks are also tried since the shape has drifted between CLI versions).
pub fn parse_codex_session_meta(line: &str) -> Option<CodexMeta> {
    let line = line.trim();
    if line.is_empty() || !line.contains("\"session_meta\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("type").and_then(Value::as_str) != Some("session_meta") {
        return None;
    }
    // The interesting fields normally live under `payload`; fall back to the
    // top level for older shapes.
    let scope = v.get("payload").unwrap_or(&v);
    let session_id = scope
        .get("id")
        .or_else(|| v.get("id"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let cwd = scope
        .get("cwd")
        .or_else(|| v.get("cwd"))
        .and_then(Value::as_str)
        .map(str::to_string);
    // Model can appear as `model`, or nested under `model.name` / similar.
    let model = scope
        .get("model")
        .or_else(|| v.get("model"))
        .and_then(crate::codex::model_name);
    Some(CodexMeta {
        parent_thread_id: scope
            .pointer("/source/subagent/thread_spawn/parent_thread_id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned),
        lineage_checked: true,
        session_id,
        cwd,
        model,
    })
}

/// A persistent map of `absolute-file-path → byte offset` that lets the tailer
/// resume exactly where it left off, so no transcript line is ever counted
/// twice — not even across daemon restarts (there is no idempotency column in
/// ClickHouse).
///
/// Backed by a JSON file written atomically (tmp file + rename) plus an
/// append-only sidecar `<path>.log` of `path\toffset` lines for the cursors
/// that moved since the last compaction ([`Self::persist`]) — a scan while an
/// agent writes appends a few hundred bytes instead of rewriting the whole
/// ~0.5 MB map. `load` replays the log over the JSON (last line wins).
#[derive(Debug, Default)]
pub struct CursorStore {
    path: PathBuf,
    offsets: HashMap<String, u64>,
    /// Keys whose offset changed since the last persist.
    dirty: std::collections::HashSet<String>,
    /// Keys removed since the last journal commit.
    removed: std::collections::HashSet<String>,
    /// A key was removed (or can't be line-encoded): the next persist must
    /// rewrite the full map.
    needs_compact: bool,
    /// Lines currently in the sidecar log (drives compaction).
    log_lines: usize,
}

impl CursorStore {
    /// Journal checkpoint, independent of the frozen legacy file format.
    pub fn checkpoint(&self) -> Value {
        serde_json::json!(self.offsets)
    }

    pub fn restore_checkpoint(&mut self, value: Value) -> Result<(), serde_json::Error> {
        self.offsets = serde_json::from_value(value)?;
        self.dirty.clear();
        self.removed.clear();
        self.needs_compact = false;
        Ok(())
    }

    /// The transaction has durably captured all offsets, including held state.
    pub fn checkpoint_committed(&mut self) {
        self.dirty.clear();
        self.removed.clear();
        self.needs_compact = false;
    }

    /// Incremental journal edits for [`CursorStore`]: mutated keys with their
    /// current offset (`Some(off)`) and evicted keys (`None`).
    pub fn dirty_checkpoint_entries(&self) -> Vec<(&str, Option<u64>)> {
        let mut out = Vec::with_capacity(self.dirty.len() + self.removed.len());
        for k in &self.dirty {
            if let Some(&off) = self.offsets.get(k) {
                out.push((k.as_str(), Some(off)));
            }
        }
        for k in &self.removed {
            out.push((k.as_str(), None));
        }
        out
    }

    /// Load the cursor map from `path`. A missing or unparseable file yields an
    /// empty store bound to that path (so the next [`Self::save`] creates it).
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let offsets = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<HashMap<String, u64>>(&s).ok())
            .unwrap_or_default();
        let mut s = Self {
            path,
            offsets,
            ..Default::default()
        };
        if let Ok(log) = std::fs::read_to_string(s.log_path()) {
            for line in log.split_inclusive('\n') {
                // A torn final line (crash mid-append: no `\n`) is skipped, so
                // that file is at worst re-read from its previous offset.
                let Some(line) = line.strip_suffix('\n') else {
                    continue;
                };
                if let Some((k, off)) = line.rsplit_once('\t') {
                    if let Ok(off) = off.parse::<u64>() {
                        s.offsets.insert(k.to_string(), off);
                    }
                }
                s.log_lines += 1;
            }
        }
        s
    }

    fn log_path(&self) -> PathBuf {
        let mut name = self
            .path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        name.push(".log");
        self.path.with_file_name(name)
    }

    /// The persisted offset for `file`, if any. The key is the file's path as a
    /// lossy UTF-8 string.
    pub fn get(&self, file: &Path) -> Option<u64> {
        self.offsets.get(&key(file)).copied()
    }

    /// True if a cursor has ever been recorded for `file` (distinct from an
    /// offset of 0, which is a real value for a freshly-tailed-from-start file).
    pub fn contains(&self, file: &Path) -> bool {
        self.offsets.contains_key(&key(file))
    }

    /// Record the new byte offset for `file` (in memory; call [`Self::save`] or
    /// [`Self::persist`] to persist).
    pub fn set(&mut self, file: &Path, offset: u64) {
        let k = key(file);
        self.removed.remove(&k);
        if self.offsets.insert(k.clone(), offset) != Some(offset) {
            self.dirty.insert(k);
        }
    }

    /// Like [`Self::set`], but reports whether the stored value changed — lets
    /// a caller skip rewriting the cursor file on scans that consumed nothing.
    pub fn set_if_changed(&mut self, file: &Path, offset: u64) -> bool {
        match self.offsets.get(&key(file)) {
            Some(&cur) if cur == offset => false,
            _ => {
                self.set(file, offset);
                true
            }
        }
    }

    /// Force `file`'s cursor into the next [`Self::persist`] even though its
    /// in-memory offset did not change (e.g. the persisted floor below a held
    /// response must move on once the response is released).
    pub fn mark_dirty(&mut self, file: &Path) {
        let k = key(file);
        if self.offsets.contains_key(&k) {
            self.dirty.insert(k);
        }
    }

    /// True when something changed since the last persist.
    pub fn is_dirty(&self) -> bool {
        self.needs_compact || !self.dirty.is_empty() || !self.removed.is_empty()
    }

    /// Drop cursors whose key fails `keep` (e.g. transcripts the CLI has since
    /// pruned). Returns how many were removed.
    pub fn retain(&mut self, mut keep: impl FnMut(&str) -> bool) -> usize {
        let mut dropped = Vec::new();
        self.offsets.retain(|k, _| {
            if keep(k) {
                true
            } else {
                dropped.push(k.clone());
                false
            }
        });
        let removed = dropped.len();
        if removed > 0 {
            for k in dropped {
                self.dirty.remove(&k);
                self.removed.insert(k);
            }
            self.needs_compact = true;
        }
        removed
    }

    /// Tracked file keys (lossy UTF-8 paths), in no particular order.
    pub fn keys(&self) -> impl Iterator<Item = &str> {
        self.offsets.keys().map(String::as_str)
    }

    /// Number of tracked files.
    pub fn len(&self) -> usize {
        self.offsets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }

    /// Atomically persist the cursor map: write to a sibling tmp file, then
    /// rename over the target so a crash mid-write never corrupts the cursors.
    /// Empties the append-only sidecar.
    pub fn save(&mut self) -> std::io::Result<()> {
        self.save_floored(|_, off| off)
    }

    fn save_floored(&mut self, floor: impl Fn(&str, u64) -> u64) -> std::io::Result<()> {
        let floored: HashMap<&str, u64> = self
            .offsets
            .iter()
            .map(|(k, v)| (k.as_str(), floor(k, *v)))
            .collect();
        otto_core::fs_atomic::write_atomic_json(&self.path, &floored, None)?;
        match std::fs::remove_file(self.log_path()) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        self.dirty.clear();
        self.removed.clear();
        self.needs_compact = false;
        self.log_lines = 0;
        Ok(())
    }

    /// Persist what changed since the last write: append one `path\toffset`
    /// line per dirty cursor to the sidecar log, or compact (full rewrite)
    /// once the log would exceed `compact_after` lines / a key was removed.
    /// `floor(key, offset)` maps each written offset (the tailer never
    /// persists a cursor past a held response). No-op when nothing changed.
    pub fn persist(
        &mut self,
        compact_after: usize,
        floor: impl Fn(&str, u64) -> u64,
    ) -> std::io::Result<()> {
        if !self.is_dirty() {
            return Ok(());
        }
        if self.needs_compact
            || self.log_lines + self.dirty.len() > compact_after
            || self
                .dirty
                .iter()
                .any(|k| k.contains('\n') || k.contains('\t'))
        {
            return self.save_floored(floor);
        }
        use std::io::Write;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut buf = String::with_capacity(self.dirty.len() * 128);
        for k in &self.dirty {
            if let Some(off) = self.offsets.get(k) {
                buf.push_str(k);
                buf.push('\t');
                buf.push_str(&floor(k, *off).to_string());
                buf.push('\n');
            }
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path())?;
        f.write_all(buf.as_bytes())?;
        self.log_lines += self.dirty.len();
        self.dirty.clear();
        Ok(())
    }
}

/// Cursor-map key for a path: lossy UTF-8 of the absolute path.
fn key(file: &Path) -> String {
    file.to_string_lossy().into_owned()
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

/// One session's last observed cumulative Codex counters, already normalized
/// into disjoint Otto buckets (`input` excludes `cache_read`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
struct CodexCounters {
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    /// Monotonic recency sequence replacing the monolithic `["codex","order"]`
    /// array in SQLite journal checkpoints.
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    seq: u64,
}

impl From<&ParsedUsage> for CodexCounters {
    fn from(value: &ParsedUsage) -> Self {
        Self {
            input: value.input,
            output: value.output,
            cache_read: value.cache_read,
            cache_write: value.cache_write,
            seq: 0,
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct CodexCounterState {
    counters: HashMap<String, CodexCounters>,
    #[serde(default)]
    order: Vec<String>,
}

#[derive(Serialize)]
struct CodexCounterStateRef<'a> {
    counters: &'a HashMap<String, CodexCounters>,
    order: Vec<&'a str>,
}

#[derive(Debug)]
struct LruNode {
    key: String,
    prev: Option<usize>,
    next: Option<usize>,
}

/// Index-backed doubly-linked list for O(1) LRU `touch` and `evict`.
#[derive(Debug, Default)]
struct LruOrder {
    nodes: Vec<Option<LruNode>>,
    free: Vec<usize>,
    index: HashMap<String, usize>,
    head: Option<usize>,
    tail: Option<usize>,
}

impl LruOrder {
    fn from_order(order: Vec<String>, counters: &HashMap<String, CodexCounters>) -> Self {
        let mut lru = Self::default();
        for key in order {
            if counters.contains_key(&key) {
                lru.touch(&key);
            }
        }
        lru
    }

    fn touch(&mut self, key: &str) {
        if let Some(&idx) = self.index.get(key) {
            self.move_to_tail(idx);
            return;
        }
        let idx = if let Some(slot) = self.free.pop() {
            slot
        } else {
            self.nodes.push(None);
            self.nodes.len() - 1
        };
        let owned = key.to_string();
        let prev = self.tail;
        self.nodes[idx] = Some(LruNode {
            key: owned.clone(),
            prev,
            next: None,
        });
        if let Some(t) = prev {
            if let Some(node) = self.nodes[t].as_mut() {
                node.next = Some(idx);
            }
        } else {
            self.head = Some(idx);
        }
        self.tail = Some(idx);
        self.index.insert(owned, idx);
    }

    fn move_to_tail(&mut self, idx: usize) {
        if self.tail == Some(idx) {
            return;
        }
        let (prev, next) = {
            let Some(node) = self.nodes[idx].as_ref() else {
                return;
            };
            (node.prev, node.next)
        };
        if let Some(p) = prev {
            if let Some(node) = self.nodes[p].as_mut() {
                node.next = next;
            }
        } else {
            self.head = next;
        }
        if let Some(n) = next {
            if let Some(node) = self.nodes[n].as_mut() {
                node.prev = prev;
            }
        }
        let old_tail = self.tail;
        if let Some(node) = self.nodes[idx].as_mut() {
            node.prev = old_tail;
            node.next = None;
        }
        if let Some(t) = old_tail {
            if let Some(node) = self.nodes[t].as_mut() {
                node.next = Some(idx);
            }
        } else {
            self.head = Some(idx);
        }
        self.tail = Some(idx);
    }

    fn pop_front(&mut self) -> Option<String> {
        let idx = self.head?;
        let node = self.nodes[idx].take()?;
        self.head = node.next;
        if let Some(n) = node.next {
            if let Some(next_node) = self.nodes[n].as_mut() {
                next_node.prev = None;
            }
        } else {
            self.tail = None;
        }
        self.index.remove(&node.key);
        self.free.push(idx);
        Some(node.key)
    }

    fn len(&self) -> usize {
        self.index.len()
    }

    fn ordered_keys(&self) -> Vec<&str> {
        let mut out = Vec::with_capacity(self.index.len());
        let mut cur = self.head;
        while let Some(idx) = cur {
            let Some(node) = self.nodes[idx].as_ref() else {
                break;
            };
            out.push(node.key.as_str());
            cur = node.next;
        }
        out
    }
}

/// Bounded, persisted cumulative counters keyed by Codex session id.
///
/// Rollout files can repeat the same token snapshot and resumes can continue a
/// session in another file. File offsets cannot deduplicate either case, so
/// this store emits only the positive delta from the last session-wide total.
/// Any regressing snapshot is treated as an older/out-of-order replay and does
/// not move the baseline; false negatives are safer than counting a resume
/// replay as a fresh multi-million-token segment.
#[derive(Debug)]
pub struct CodexCounterStore {
    path: PathBuf,
    cap: usize,
    counters: HashMap<String, CodexCounters>,
    lru: LruOrder,
    next_seq: u64,
    dirty_keys: std::collections::HashSet<String>,
    removed_keys: std::collections::HashSet<String>,
    /// True after loading a legacy checkpoint that carried `["codex","order"]`
    /// so the next incremental commit deletes the monolithic 46 KB row.
    legacy_order_present: bool,
}

impl CodexCounterStore {
    pub fn checkpoint(&self) -> Value {
        serde_json::json!({ "counters": &self.counters })
    }

    pub fn restore_checkpoint(&mut self, value: Value) -> Result<(), serde_json::Error> {
        let mut parsed: CodexCounterState = serde_json::from_value(value)?;
        let legacy_order_present = !parsed.order.is_empty();
        let mut next_seq = 0u64;
        if legacy_order_present {
            let lru = LruOrder::from_order(parsed.order, &parsed.counters);
            let ordered: Vec<String> = lru.ordered_keys().into_iter().map(str::to_owned).collect();
            for key in ordered {
                if let Some(c) = parsed.counters.get_mut(&key) {
                    next_seq += 1;
                    if c.seq == 0 {
                        c.seq = next_seq;
                    } else {
                        next_seq = next_seq.max(c.seq);
                    }
                }
            }
            self.lru = lru;
        } else {
            let mut keyed: Vec<(u64, String)> = parsed
                .counters
                .iter()
                .map(|(k, v)| (v.seq, k.clone()))
                .collect();
            keyed.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
            let mut lru = LruOrder::default();
            for (seq, key) in keyed {
                next_seq = next_seq.max(seq);
                lru.touch(&key);
            }
            self.lru = lru;
        }
        self.counters = parsed.counters;
        self.next_seq = next_seq;
        self.evict();
        self.dirty_keys.clear();
        self.removed_keys.clear();
        self.legacy_order_present = legacy_order_present;
        Ok(())
    }

    pub fn is_dirty(&self) -> bool {
        !self.dirty_keys.is_empty() || !self.removed_keys.is_empty() || self.legacy_order_present
    }

    /// Incremental journal edits for [`CodexCounterStore`]: returns
    /// `(clear_legacy_order, entries)` where each entry is `(session_id, Some(value))`
    /// for mutated sessions or `(session_id, None)` for evicted sessions.
    pub fn dirty_checkpoint_entries(&self) -> (bool, Vec<(&str, Option<Value>)>) {
        let mut out = Vec::with_capacity(self.dirty_keys.len() + self.removed_keys.len());
        for k in &self.dirty_keys {
            if let Some(c) = self.counters.get(k) {
                out.push((k.as_str(), Some(serde_json::json!(c))));
            }
        }
        for k in &self.removed_keys {
            out.push((k.as_str(), None));
        }
        (self.legacy_order_present, out)
    }

    pub fn checkpoint_committed(&mut self) {
        self.dirty_keys.clear();
        self.removed_keys.clear();
        self.legacy_order_present = false;
    }

    pub fn load(path: impl Into<PathBuf>, cap: usize) -> Self {
        let path = path.into();
        let state = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<CodexCounterState>(&s).ok())
            .unwrap_or_default();
        let lru = LruOrder::from_order(state.order, &state.counters);
        let next_seq = state.counters.values().map(|c| c.seq).max().unwrap_or(0);
        let mut store = Self {
            path,
            cap: cap.max(1),
            counters: state.counters,
            lru,
            next_seq,
            dirty_keys: std::collections::HashSet::new(),
            removed_keys: std::collections::HashSet::new(),
            legacy_order_present: false,
        };
        store.evict();
        store.dirty_keys.clear();
        store.removed_keys.clear();
        store
    }

    /// Establish or replace a baseline without emitting usage. Used when the
    /// byte cursor skips pre-existing transcript history at startup.
    pub fn seed(&mut self, session_id: &str, usage: &ParsedUsage) {
        let mut current = CodexCounters::from(usage);
        if self.counters.get(session_id).is_some_and(|previous| {
            current.input < previous.input
                || current.output < previous.output
                || current.cache_read < previous.cache_read
                || current.cache_write < previous.cache_write
        }) {
            return;
        }
        self.next_seq += 1;
        current.seq = self.next_seq;
        self.counters.insert(session_id.to_string(), current);
        self.removed_keys.remove(session_id);
        self.dirty_keys.insert(session_id.to_string());
        self.touch(session_id);
        self.evict();
    }

    /// Apply a cumulative snapshot and return only its newly accrued usage.
    pub fn apply(&mut self, session_id: &str, usage: &ParsedUsage) -> Option<ParsedUsage> {
        let mut current = CodexCounters::from(usage);
        let previous = match self.counters.get(session_id).copied() {
            Some(previous) => previous,
            None => {
                self.seed(session_id, usage);
                return (current.input != 0
                    || current.output != 0
                    || current.cache_read != 0
                    || current.cache_write != 0)
                    .then(|| usage.clone());
            }
        };

        if current.input < previous.input
            || current.output < previous.output
            || current.cache_read < previous.cache_read
            || current.cache_write < previous.cache_write
        {
            return None;
        }

        let delta = ParsedUsage {
            model: usage.model.clone(),
            input: current.input - previous.input,
            output: current.output - previous.output,
            cache_read: current.cache_read - previous.cache_read,
            cache_write: current.cache_write - previous.cache_write,
        };
        if delta.input == 0 && delta.output == 0 && delta.cache_read == 0 && delta.cache_write == 0
        {
            return None;
        }
        self.next_seq += 1;
        current.seq = self.next_seq;
        self.counters.insert(session_id.to_string(), current);
        self.removed_keys.remove(session_id);
        self.dirty_keys.insert(session_id.to_string());
        self.touch(session_id);
        self.evict();
        Some(delta)
    }

    fn touch(&mut self, session_id: &str) {
        self.lru.touch(session_id);
    }

    fn evict(&mut self) {
        while self.lru.len() > self.cap {
            if let Some(old) = self.lru.pop_front() {
                self.counters.remove(&old);
                self.dirty_keys.remove(&old);
                self.removed_keys.insert(old);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.counters.len()
    }

    pub fn is_empty(&self) -> bool {
        self.counters.is_empty()
    }

    pub fn contains(&self, session_id: &str) -> bool {
        self.counters.contains_key(session_id)
    }

    pub fn save(&self) -> std::io::Result<()> {
        otto_core::fs_atomic::write_atomic_json(
            &self.path,
            &CodexCounterStateRef {
                counters: &self.counters,
                order: self.lru.ordered_keys(),
            },
            None,
        )?;
        Ok(())
    }
}

/// A bounded, persisted set of already-counted Claude dedup keys
/// (see [`ClaudeLine::dedup_key`]).
///
/// The byte-offset cursor guarantees no *line* is read twice, but one API
/// response spans several lines and resumed sessions replay old lines into new
/// files — so a *response* can still arrive more than once. This set is the
/// response-level guard. It is persisted next to the cursor file (same atomic
/// tmp+rename pattern, insertion order preserved as a JSON array) so restarts
/// don't re-count, and FIFO-capped so it can't grow without bound: at real
/// transcript rates the cap covers months of history, far longer than any
/// resume replays reach back.
///
/// Persistence is two files: the frozen JSON array at `path` (a compacted
/// snapshot) plus an append-only sidecar `<path>.log` (one key per line) that
/// [`Self::append_pending`] extends with just the keys inserted since the last
/// write. That turns the per-scan persist from rewriting a multi-MB array into
/// appending a few hundred bytes; [`Self::save`] compacts (rewrites the array,
/// empties the log). `load` replays the log over the array, so a crash between
/// the two is harmless — a torn final log line is at worst one junk key.
#[derive(Debug)]
pub struct SeenKeys {
    path: PathBuf,
    checkpoint_offset: u64,
    cap: usize,
    /// 128-bit hashes of the keys, oldest first — ONE 16-byte copy per key.
    /// The old `HashSet<String>` + `VecDeque<String>` pair held every ~57-char
    /// key twice (~20 MB resident at the 100k cap); this is ~2.5 MB.
    set: indexmap::IndexSet<u128>,
    /// Keys inserted since the last `save`/`append_pending`.
    pending: Vec<u128>,
    /// Chunk IDs (`(checkpoint_offset + index) / 256`) mutated since the last
    /// journal commit; only these ~9 KB chunks are serialized per commit.
    dirty_chunks: std::collections::BTreeSet<u64>,
    /// Chunk IDs fully drained by FIFO eviction since the last journal commit.
    removed_chunks: std::collections::BTreeSet<u64>,
    /// True when `checkpoint_offset` moved since the last journal commit.
    offset_dirty: bool,
    /// Lines currently in the sidecar log (drives compaction).
    log_lines: usize,
}

/// Hash a dedup key into the 128-bit id [`SeenKeys`] stores. xxh3-128: a
/// collision (two distinct responses folded into one) needs ~2^64 keys.
pub fn seen_key_hash(key: &str) -> u128 {
    xxhash_rust::xxh3::xxh3_128(key.as_bytes())
}

/// Decode one persisted entry: the current format writes each key's hash as 32
/// lowercase hex chars; older files hold the raw `msg_…:req_…` key, which is
/// hashed on load (a raw key always contains `:`, so it never parses as hex).
fn decode_seen_entry(entry: &str) -> u128 {
    if entry.len() == 32 && entry.bytes().all(|b| b.is_ascii_hexdigit()) {
        if let Ok(h) = u128::from_str_radix(entry, 16) {
            return h;
        }
    }
    seen_key_hash(entry)
}

fn encode_seen_entry(h: u128) -> String {
    format!("{h:032x}")
}

/// Incremental chunk edit batch returned by [`SeenKeys::dirty_checkpoint_chunks`]
/// and [`SeenKeys::take_dirty_chunks`]: `(new_offset_if_changed, Vec<(chunk_id, Option<keys>)>)`.
pub type SeenChunkEdits = (Option<u64>, Vec<(u64, Option<Vec<String>>)>);

impl SeenKeys {
    /// Stable 256-key chunks avoid rewriting the entire seen set on each scan.
    /// Absolute positions survive FIFO eviction, so only the boundary chunks
    /// change. The legacy JSON/log representation remains untouched.
    pub fn checkpoint(&self) -> Value {
        let mut chunks: std::collections::BTreeMap<u64, Vec<String>> = Default::default();
        for (i, hash) in self.set.iter().enumerate() {
            chunks
                .entry((self.checkpoint_offset + i as u64) / 256)
                .or_default()
                .push(format!("{hash:032x}"));
        }
        serde_json::json!({"offset": self.checkpoint_offset, "chunks": chunks})
    }

    pub fn restore_checkpoint(&mut self, value: Value) -> Result<(), serde_json::Error> {
        #[derive(Deserialize)]
        struct State {
            offset: u64,
            chunks: std::collections::BTreeMap<u64, Vec<String>>,
        }
        let state: State = serde_json::from_value(value)?;
        self.checkpoint_offset = state.offset;
        self.set.clear();
        for key in state.chunks.into_values().flatten() {
            self.set.insert(decode_seen_entry(&key));
        }
        self.evict();
        self.pending.clear();
        self.dirty_chunks.clear();
        self.removed_chunks.clear();
        self.offset_dirty = false;
        Ok(())
    }

    pub fn checkpoint_committed(&mut self) {
        self.pending.clear();
        self.dirty_chunks.clear();
        self.removed_chunks.clear();
        self.offset_dirty = false;
    }

    /// Encode one 256-key chunk in O(256) without scanning the entire set.
    fn encode_chunk(&self, chunk_id: u64) -> Option<Vec<String>> {
        let chunk_start = chunk_id.saturating_mul(256);
        let chunk_end = chunk_start.saturating_add(256);
        let start_idx = chunk_start.saturating_sub(self.checkpoint_offset) as usize;
        let end_idx =
            (chunk_end.saturating_sub(self.checkpoint_offset) as usize).min(self.set.len());
        if start_idx >= end_idx {
            return None;
        }
        let mut out = Vec::with_capacity(end_idx - start_idx);
        for i in start_idx..end_idx {
            if let Some(&h) = self.set.get_index(i) {
                out.push(format!("{h:032x}"));
            }
        }
        (!out.is_empty()).then_some(out)
    }

    /// Snapshot of dirty chunk edits for an incremental journal commit:
    /// `(new_offset_if_changed, Vec<(chunk_id, Some(keys) | None)>)`.
    /// Does not clear dirty state until [`Self::checkpoint_committed`] so a
    /// failed SQLite commit can safely retry.
    pub fn dirty_checkpoint_chunks(&self) -> SeenChunkEdits {
        let mut out = Vec::with_capacity(self.removed_chunks.len() + self.dirty_chunks.len());
        for &c in &self.removed_chunks {
            out.push((c, None));
        }
        for &c in &self.dirty_chunks {
            out.push((c, self.encode_chunk(c)));
        }
        (self.offset_dirty.then_some(self.checkpoint_offset), out)
    }

    /// Take and clear the dirty chunk edits (convenience for callers that own
    /// their own durability retry).
    pub fn take_dirty_chunks(&mut self) -> SeenChunkEdits {
        let snapshot = self.dirty_checkpoint_chunks();
        self.dirty_chunks.clear();
        self.removed_chunks.clear();
        self.offset_dirty = false;
        snapshot
    }

    /// Load from `path`, keeping at most `cap` keys (oldest evicted first). A
    /// missing or unparseable file yields an empty store bound to that path.
    /// Accepts both the legacy raw-key array and the hashed form.
    pub fn load(path: impl Into<PathBuf>, cap: usize) -> Self {
        let path = path.into();
        let entries: Vec<String> = std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
            .unwrap_or_default();
        // Sized once to the cap: the set fills to it within weeks and then
        // stays there, so growth-doubling would only overshoot.
        let mut set = indexmap::IndexSet::with_capacity(cap.max(1) + cap / 16 + 1);
        for e in &entries {
            set.insert(decode_seen_entry(e));
        }
        drop(entries);
        let mut s = Self {
            path,
            checkpoint_offset: 0,
            cap: cap.max(1),
            set,
            pending: Vec::new(),
            dirty_chunks: std::collections::BTreeSet::new(),
            removed_chunks: std::collections::BTreeSet::new(),
            offset_dirty: false,
            log_lines: 0,
        };
        // Replay the append-only sidecar (keys persisted since the last
        // compaction). Missing file = nothing appended yet.
        if let Ok(log) = std::fs::read_to_string(s.log_path()) {
            for k in log.lines().filter(|l| !l.is_empty()) {
                s.log_lines += 1;
                s.set.insert(decode_seen_entry(k));
            }
        }
        let over = s.set.len().saturating_sub(s.cap);
        s.set.drain(..over);
        s
    }

    fn log_path(&self) -> PathBuf {
        let mut name = self
            .path
            .file_name()
            .map(|n| n.to_os_string())
            .unwrap_or_default();
        name.push(".log");
        self.path.with_file_name(name)
    }

    /// True when keys were inserted since the last persist.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
            || !self.dirty_chunks.is_empty()
            || !self.removed_chunks.is_empty()
            || self.offset_dirty
    }

    /// Persist only the keys inserted since the last write by appending them
    /// to the sidecar log; compacts via [`Self::save`] once the log holds more
    /// than `compact_after` lines.
    pub fn append_pending(&mut self, compact_after: usize) -> std::io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        if self.log_lines + self.pending.len() > compact_after {
            return self.save();
        }
        use std::io::Write;
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut buf = String::with_capacity(self.pending.len() * 33);
        for h in &self.pending {
            buf.push_str(&encode_seen_entry(*h));
            buf.push('\n');
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.log_path())?;
        f.write_all(buf.as_bytes())?;
        self.log_lines += self.pending.len();
        self.pending.clear();
        self.pending.shrink_to(1024);
        self.dirty_chunks.clear();
        self.removed_chunks.clear();
        self.offset_dirty = false;
        Ok(())
    }

    pub fn contains(&self, key: &str) -> bool {
        self.set.contains(&seen_key_hash(key))
    }

    /// Insert `key`; returns `true` if it was new (i.e. this occurrence should
    /// be counted) and `false` if it was already present (a duplicate).
    pub fn insert(&mut self, key: &str) -> bool {
        self.insert_hash(seen_key_hash(key))
    }

    /// [`Self::insert`] for an already-hashed key ([`seen_key_hash`]).
    pub fn insert_hash(&mut self, h: u128) -> bool {
        if !self.set.insert(h) {
            return false;
        }
        let chunk_id = (self.checkpoint_offset + (self.set.len() - 1) as u64) / 256;
        self.removed_chunks.remove(&chunk_id);
        self.dirty_chunks.insert(chunk_id);
        self.pending.push(h);
        self.evict();
        true
    }

    /// Evict oldest-first back down to `cap` once the set overshoots it by
    /// the slack. Removing from the front of an `IndexSet` shifts (and
    /// re-indexes) every entry, so doing it once per insert at the cap would
    /// be O(n) per key; batching keeps inserts amortized O(1).
    fn evict(&mut self) {
        if self.set.len() > self.cap + self.slack() {
            let old_first = self.checkpoint_offset / 256;
            let over = self.set.len() - self.cap;
            self.set.drain(..over);
            self.checkpoint_offset += over as u64;
            self.offset_dirty = true;
            let new_first = self.checkpoint_offset / 256;
            for c in old_first..new_first {
                self.dirty_chunks.remove(&c);
                self.removed_chunks.insert(c);
            }
            if !self.set.is_empty() && !self.checkpoint_offset.is_multiple_of(256) {
                self.removed_chunks.remove(&new_first);
                self.dirty_chunks.insert(new_first);
            } else if self.set.is_empty() && old_first == new_first {
                self.dirty_chunks.remove(&old_first);
                self.removed_chunks.insert(old_first);
            }
        }
    }

    fn slack(&self) -> usize {
        self.cap / 16
    }

    pub fn len(&self) -> usize {
        self.set.len()
    }

    pub fn is_empty(&self) -> bool {
        self.set.is_empty()
    }

    /// Approximate heap bytes held by the set (measurability guard).
    pub fn approx_heap_bytes(&self) -> usize {
        // IndexSet = an entries Vec of (u64 hash, u128) + a hashbrown index
        // table (one usize + one control byte per bucket, 7/8 load factor).
        let buckets = (self.set.capacity() * 8 / 7).next_power_of_two();
        self.set.capacity() * 24
            + buckets * (std::mem::size_of::<usize>() + 1)
            + self.pending.capacity() * 16
    }

    /// Atomically persist the full set (tmp file + rename), like
    /// [`CursorStore::save`], then empty the append-only sidecar (its keys are
    /// now in the array). Clears the pending list. Entries are written as
    /// 32-hex hashes (same JSON-array-of-strings shape as before).
    pub fn save(&mut self) -> std::io::Result<()> {
        otto_core::fs_atomic::write_atomic_with(&self.path, None, |file| {
            use std::io::{BufWriter, Write as _};
            let mut w = BufWriter::new(&*file);
            w.write_all(b"[")?;
            for (i, h) in self.set.iter().enumerate() {
                if i > 0 {
                    w.write_all(b",")?;
                }
                write!(w, "\"{h:032x}\"")?;
            }
            w.write_all(b"]")?;
            w.flush()
        })?;
        match std::fs::remove_file(self.log_path()) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        self.log_lines = 0;
        self.pending.clear();
        self.dirty_chunks.clear();
        self.removed_chunks.clear();
        self.offset_dirty = false;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // ── Claude ──────────────────────────────────────────────────────────────

    #[test]
    fn parse_claude_assistant_line_extracts_all_fields() {
        // Real shape from the research doc.
        let line = r#"{
            "type": "assistant",
            "uuid": "41192d16-aaaa",
            "timestamp": "2026-06-15T18:20:13.595Z",
            "sessionId": "sess-1",
            "requestId": "req_011Ccd",
            "message": {
                "id": "msg_01Xezx",
                "model": "claude-opus-4-8",
                "stop_reason": "tool_use",
                "usage": {
                    "input_tokens": 14354,
                    "output_tokens": 332,
                    "cache_read_input_tokens": 15826,
                    "cache_creation_input_tokens": 9729,
                    "service_tier": "standard"
                }
            }
        }"#;
        let got = parse_claude_line(line).expect("assistant line parses");
        assert_eq!(
            got,
            ClaudeLine {
                usage: ParsedUsage {
                    model: "claude-opus-4-8".to_string(),
                    input: 14354,
                    output: 332,
                    cache_read: 15826,
                    cache_write: 9729,
                },
                dedup_key: Some("msg_01Xezx:req_011Ccd".to_string()),
                timestamp: Some("2026-06-15T18:20:13.595Z".to_string()),
                cache_write_1h: 0,
                complete: true,
            }
        );
    }

    /// Claude Code reports the cache-write TTL split (real shape, from a
    /// claude-opus-5-5 transcript); an odd `cache_creation` never fails a line.
    #[test]
    fn parse_claude_keeps_the_one_hour_cache_write_share() {
        let line = r#"{"type":"assistant","requestId":"req_A","timestamp":"2026-09-29T08:00:01Z","message":{"id":"msg_A","model":"claude-opus-5-5","usage":{"input_tokens":2,"cache_creation_input_tokens":38854,"cache_read_input_tokens":24932,"output_tokens":185,"cache_creation":{"ephemeral_1h_input_tokens":38854,"ephemeral_5m_input_tokens":0}}}}"#;
        let got = parse_claude_line(line).unwrap();
        assert_eq!((got.usage.cache_write, got.cache_write_1h), (38854, 38854));
        for odd in [r#"null"#, r#""x""#, r#"{}"#] {
            let line = format!(
                r#"{{"type":"assistant","message":{{"usage":{{"cache_creation_input_tokens":5,"cache_creation":{odd}}}}}}}"#
            );
            let got = parse_claude_line(&line).expect("parses");
            assert_eq!((got.usage.cache_write, got.cache_write_1h), (5, 0));
        }
    }

    #[test]
    fn parse_claude_missing_token_fields_default_to_zero() {
        // assistant + usage object present, but only partial counts.
        let line = r#"{"type":"assistant","message":{"model":"claude-sonnet-4","usage":{"input_tokens":100}}}"#;
        let got = parse_claude_line(line).expect("parses");
        assert_eq!(
            got.usage,
            ParsedUsage {
                model: "claude-sonnet-4".to_string(),
                input: 100,
                output: 0,
                cache_read: 0,
                cache_write: 0,
            }
        );
        // No message.id → nothing to dedup on; no timestamp on the line.
        assert_eq!(got.dedup_key, None);
        assert_eq!(got.timestamp, None);
    }

    #[test]
    fn parse_claude_dedup_key_without_request_id_uses_message_id() {
        // message ids are unique per API response, so the id alone still
        // identifies the response when requestId is absent.
        let line = r#"{"type":"assistant","message":{"id":"msg_9","usage":{"input_tokens":1}}}"#;
        let got = parse_claude_line(line).expect("parses");
        assert_eq!(got.dedup_key, Some("msg_9:".to_string()));
    }

    #[test]
    fn parse_claude_multi_block_lines_share_one_dedup_key() {
        // One API response with N content blocks = N transcript lines, all
        // repeating the same message.id + requestId + usage. The key must be
        // identical across them so exactly one is counted.
        let mk = |uuid: &str| {
            format!(
                r#"{{"type":"assistant","uuid":"{uuid}","requestId":"req_1","message":{{"id":"msg_1","usage":{{"input_tokens":5,"output_tokens":7}}}}}}"#
            )
        };
        let a = parse_claude_line(&mk("aaaa")).unwrap();
        let b = parse_claude_line(&mk("bbbb")).unwrap();
        assert_eq!(a.dedup_key, b.dedup_key);
        assert!(a.dedup_key.is_some());
    }

    // ── ResponseFolder (streamed multi-line responses) ──────────────────────

    /// A streamed line: `stop` = Some("tool_use") on the final line.
    fn streamed(msg: &str, output: u64, stop: Option<&str>, ts: &str) -> String {
        let stop = stop.map(|s| format!("\"{s}\"")).unwrap_or("null".into());
        format!(
            r#"{{"type":"assistant","timestamp":"{ts}","requestId":"req_{msg}","message":{{"id":"msg_{msg}","model":"claude-opus-5-5","stop_reason":{stop},"usage":{{"input_tokens":2,"output_tokens":{output},"cache_read_input_tokens":1000,"cache_creation_input_tokens":50}}}}}}"#
        )
    }

    fn fold_lines(
        lines: &[String],
        seen: &mut SeenKeys,
        folder: &mut ResponseFolder,
    ) -> Vec<ClaudeLine> {
        let mut held = None;
        let mut out = Vec::new();
        let mut off = 0u64;
        for l in lines {
            if let Some(p) = parse_claude_line(l) {
                folder.push(&mut held, p, off, seen, &mut out);
            }
            off += l.len() as u64 + 1;
        }
        folder.release(&mut held, seen, &mut out);
        out
    }

    #[test]
    fn parse_claude_complete_follows_stop_reason() {
        let partial = parse_claude_line(&streamed("a", 5, None, "t")).unwrap();
        let done = parse_claude_line(&streamed("a", 141, Some("tool_use"), "t")).unwrap();
        assert!(!partial.complete);
        assert!(done.complete);
    }

    #[test]
    fn folder_keeps_the_final_usage_of_a_streamed_response() {
        // Real subagent shape: first line partial (5), last line final (141).
        let dir = tempfile::tempdir().unwrap();
        let mut seen = SeenKeys::load(dir.path().join("seen.json"), 100);
        let mut folder = ResponseFolder::new(100);
        let lines = vec![
            streamed("a", 5, None, "2026-10-03T08:00:00Z"),
            streamed("a", 141, Some("tool_use"), "2026-10-03T08:00:04Z"),
            streamed("b", 7, None, "2026-10-03T08:01:00Z"),
            streamed("b", 300, Some("tool_use"), "2026-10-03T08:01:09Z"),
            // A third, single-line response and a multi-block repeat of it.
            streamed("c", 590, Some("end_turn"), "2026-10-03T08:02:00Z"),
            streamed("c", 590, Some("end_turn"), "2026-10-03T08:02:00Z"),
        ];
        let out = fold_lines(&lines, &mut seen, &mut folder);
        let outputs: Vec<u64> = out.iter().map(|l| l.usage.output).collect();
        assert_eq!(outputs, vec![141, 300, 590], "one FINAL row per response");
        // Input/cache are counted once per response, not per line.
        assert_eq!(out.iter().map(|l| l.usage.cache_read).sum::<u64>(), 3000);
        // The call's start time is kept.
        assert_eq!(out[0].timestamp.as_deref(), Some("2026-10-03T08:00:00Z"));
        // Replaying the same transcript (a resume) counts nothing again.
        assert!(fold_lines(&lines, &mut seen, &mut folder).is_empty());
    }

    #[test]
    fn folder_releases_a_response_without_stop_reason_on_the_next_key() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = SeenKeys::load(dir.path().join("seen.json"), 100);
        let mut folder = ResponseFolder::new(100);
        let mut held = None;
        let mut out = Vec::new();
        for (i, l) in [streamed("a", 5, None, "t1"), streamed("a", 90, None, "t1")]
            .iter()
            .enumerate()
        {
            folder.push(
                &mut held,
                parse_claude_line(l).unwrap(),
                i as u64,
                &mut seen,
                &mut out,
            );
        }
        assert!(out.is_empty(), "still streaming — held, not counted");
        assert_eq!(held.as_ref().map(|h| h.start_offset), Some(0));
        folder.push(
            &mut held,
            parse_claude_line(&streamed("b", 1, None, "t2")).unwrap(),
            9,
            &mut seen,
            &mut out,
        );
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].usage.output, 90);
        assert!(seen.contains("msg_a:req_a"));
        assert!(
            !seen.contains("msg_b:req_b"),
            "b is held until it completes"
        );
    }

    #[test]
    fn folder_emits_a_correction_when_a_released_response_grows_later() {
        // Idle release mid-stream (the tailer saw no growth for a scan), then
        // the final line lands: the difference is recorded as a delta row.
        let dir = tempfile::tempdir().unwrap();
        let mut seen = SeenKeys::load(dir.path().join("seen.json"), 100);
        let mut folder = ResponseFolder::new(100);
        let first = fold_lines(&[streamed("a", 5, None, "t0")], &mut seen, &mut folder);
        assert_eq!(first[0].usage.output, 5);
        let later = fold_lines(
            &[streamed("a", 141, Some("tool_use"), "t9")],
            &mut seen,
            &mut folder,
        );
        assert_eq!(later.len(), 1);
        assert_eq!(later[0].usage.output, 136, "only the missing output");
        assert_eq!(later[0].usage.input + later[0].usage.cache_read, 0);
        assert_eq!(
            later[0].timestamp.as_deref(),
            Some("t0"),
            "dated like the call"
        );
        // Nothing more to correct on a repeat.
        assert!(fold_lines(
            &[streamed("a", 141, Some("tool_use"), "t9")],
            &mut seen,
            &mut folder
        )
        .is_empty());
    }

    #[test]
    fn folder_counts_keyless_lines_immediately() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = SeenKeys::load(dir.path().join("seen.json"), 100);
        let mut folder = ResponseFolder::new(100);
        let l = r#"{"type":"assistant","message":{"usage":{"output_tokens":3}}}"#.to_string();
        assert_eq!(fold_lines(&[l.clone(), l], &mut seen, &mut folder).len(), 2);
    }

    #[test]
    fn parse_claude_non_assistant_line_is_none() {
        let line = r#"{"type":"user","message":{"content":"hi"}}"#;
        assert_eq!(parse_claude_line(line), None);
    }

    #[test]
    fn parse_claude_assistant_without_usage_is_none() {
        let line = r#"{"type":"assistant","message":{"model":"claude-opus-4"}}"#;
        assert_eq!(parse_claude_line(line), None);
    }

    #[test]
    fn parse_claude_malformed_line_is_none() {
        assert_eq!(parse_claude_line("{not json"), None);
        assert_eq!(parse_claude_line(""), None);
        assert_eq!(parse_claude_line("   "), None);
    }

    // ── Codex ───────────────────────────────────────────────────────────────

    #[test]
    fn parse_codex_token_count_uses_cumulative_total_without_reasoning_twice() {
        // Real shape: token_count snapshots can repeat, so the tailer must
        // difference the cumulative total rather than sum `last_token_usage`.
        let line = r#"{
            "timestamp": "2026-06-18T05:53:42.634Z",
            "type": "event_msg",
            "payload": {
                "type": "token_count",
                "info": {
                    "total_token_usage": {
                        "input_tokens": 999999,
                        "cached_input_tokens": 888888,
                        "output_tokens": 777777,
                        "reasoning_output_tokens": 666666,
                        "total_tokens": 999999
                    },
                    "last_token_usage": {
                        "input_tokens": 46563,
                        "cached_input_tokens": 8576,
                        "output_tokens": 500,
                        "reasoning_output_tokens": 152,
                        "total_tokens": 47063
                    },
                    "model_context_window": 258400
                }
            }
        }"#;
        assert_eq!(parse_codex_record(line).unwrap().last_tokens, Some(47063));
        let got = parse_codex_line(line, "codex").expect("token_count parses");
        assert_eq!(
            got,
            ParsedUsage {
                model: "codex".to_string(),
                input: 999999 - 888888,
                // `reasoning_output_tokens` is already a subset of output.
                output: 777777,
                cache_read: 888888,
                cache_write: 0,
            }
        );
        assert_eq!(got.input + got.cache_read, 999999);
    }

    #[test]
    fn parse_codex_uses_fallback_model() {
        let line = r#"{"type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":10,"output_tokens":2,"cached_input_tokens":0,"reasoning_output_tokens":1}}}}"#;
        let got = parse_codex_line(line, "gpt-5").expect("parses");
        assert_eq!(got.model, "gpt-5");
        assert_eq!(got.input, 10);
        assert_eq!(got.output, 2);
    }

    #[test]
    fn parse_codex_non_token_count_event_is_none() {
        let line = r#"{"type":"event_msg","payload":{"type":"agent_message","message":"hi"}}"#;
        assert_eq!(parse_codex_line(line, "codex"), None);
    }

    #[test]
    fn parse_codex_non_event_msg_is_none() {
        let line = r#"{"type":"response_item","payload":{"type":"message"}}"#;
        assert_eq!(parse_codex_line(line, "codex"), None);
        assert_eq!(parse_codex_line("{garbage", "codex"), None);
        assert_eq!(parse_codex_line("", "codex"), None);
    }

    #[test]
    fn parse_codex_session_meta_extracts_cwd_and_model() {
        let line = r#"{
            "type": "session_meta",
            "payload": {
                "id": "019ed94a",
                "cwd": "/Users/itziklavon/otto_os",
                "model": "gpt-5-codex",
                "cli_version": "1.2.3"
            }
        }"#;
        let got = parse_codex_session_meta(line).expect("session_meta parses");
        assert_eq!(got.session_id.as_deref(), Some("019ed94a"));
        assert_eq!(got.cwd.as_deref(), Some("/Users/itziklavon/otto_os"));
        assert_eq!(got.model.as_deref(), Some("gpt-5-codex"));
    }

    #[test]
    fn parse_codex_session_meta_without_model_is_ok() {
        let line = r#"{"type":"session_meta","payload":{"cwd":"/tmp/x"}}"#;
        let got = parse_codex_session_meta(line).expect("parses");
        assert_eq!(got.cwd.as_deref(), Some("/tmp/x"));
        assert_eq!(got.model, None);
    }

    #[test]
    fn parse_codex_session_meta_nested_model_object() {
        let line = r#"{"type":"session_meta","payload":{"cwd":"/tmp/x","model":{"name":"Gemini-ish","id":"m1"}}}"#;
        let got = parse_codex_session_meta(line).expect("parses");
        assert_eq!(got.model.as_deref(), Some("Gemini-ish"));
    }

    #[test]
    fn parse_codex_session_meta_on_other_line_is_none() {
        let line = r#"{"type":"event_msg","payload":{"type":"token_count"}}"#;
        assert_eq!(parse_codex_session_meta(line), None);
    }

    // ── CodexCounterStore ───────────────────────────────────────────────────

    fn codex_total(input: u64, output: u64, cache_read: u64) -> ParsedUsage {
        ParsedUsage {
            model: "gpt-5-codex".to_string(),
            input,
            output,
            cache_read,
            cache_write: 0,
        }
    }

    #[test]
    fn codex_tailer_and_restart_baseline_include_final_thread_snapshot() {
        let lines = include_str!("../fixtures/codex-new/02-file-change-token-usage.jsonl");
        let dir = tempfile::tempdir().unwrap();
        let mut store = CodexCounterStore::load(dir.path().join("codex.json"), 100);
        let output: u64 = lines
            .lines()
            .filter_map(parse_codex_record)
            .filter_map(|r| store.apply("test", &r.usage?))
            .map(|u| u.output)
            .sum();
        assert_eq!(output, 6534);
        let baseline = lines
            .lines()
            .rev()
            .find_map(|line| parse_codex_line(line, "gpt-5-codex"))
            .unwrap();
        assert_eq!(baseline, codex_total(266180 - 234496, 6534, 234496));
        assert_eq!(store.apply("test", &baseline), None);
        assert!(parse_codex_record(
            r#"{"type":"token_usage_record","payload":{"usage":{"output_tokens":10}}}"#
        )
        .is_none());
    }

    #[test]
    fn codex_counter_store_emits_only_monotonic_deltas() {
        let dir = tempfile::tempdir().unwrap();
        let mut store = CodexCounterStore::load(dir.path().join("codex.json"), 100);

        assert_eq!(
            store.apply("session-1", &codex_total(10, 2, 80)),
            Some(codex_total(10, 2, 80))
        );
        assert_eq!(
            store.apply("session-1", &codex_total(14, 5, 110)),
            Some(codex_total(4, 3, 30))
        );
        assert_eq!(store.apply("session-1", &codex_total(14, 5, 110)), None);
        // A replayed older snapshot must not reset the baseline or count again.
        assert_eq!(store.apply("session-1", &codex_total(12, 4, 90)), None);
        assert_eq!(
            store.apply("session-1", &codex_total(15, 6, 120)),
            Some(codex_total(1, 1, 10))
        );
    }

    #[test]
    fn codex_counter_store_persists_and_caps_recent_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("codex.json");
        let mut store = CodexCounterStore::load(&path, 2);
        store.seed("a", &codex_total(1, 1, 1));
        store.seed("b", &codex_total(2, 2, 2));
        store.seed("c", &codex_total(3, 3, 3));
        store.save().unwrap();

        let mut reloaded = CodexCounterStore::load(&path, 2);
        assert_eq!(reloaded.len(), 2);
        assert_eq!(
            reloaded.apply("c", &codex_total(4, 4, 4)),
            Some(codex_total(1, 1, 1))
        );
        // `a` was evicted, so seeing it again establishes a fresh baseline.
        assert_eq!(
            reloaded.apply("a", &codex_total(1, 1, 1)),
            Some(codex_total(1, 1, 1))
        );
    }

    // ── CursorStore ───────────────────────────────────────────────────────────

    #[test]
    fn cursor_store_roundtrips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let cursor_path = dir.path().join("usage_tailer.json");
        let file_a = dir.path().join("a.jsonl");
        let file_b = dir.path().join("b.jsonl");

        let mut store = CursorStore::load(&cursor_path);
        assert!(store.is_empty());
        assert_eq!(store.get(&file_a), None);
        assert!(!store.contains(&file_a));

        store.set(&file_a, 128);
        store.set(&file_b, 0); // 0 is a real, persisted value
        store.save().unwrap();

        let reloaded = CursorStore::load(&cursor_path);
        assert_eq!(reloaded.get(&file_a), Some(128));
        assert_eq!(reloaded.get(&file_b), Some(0));
        assert!(reloaded.contains(&file_b)); // distinct from "never seen"
        assert_eq!(reloaded.len(), 2);
    }

    #[test]
    fn cursor_store_missing_file_is_empty_not_error() {
        let dir = tempfile::tempdir().unwrap();
        let store = CursorStore::load(dir.path().join("does-not-exist.json"));
        assert!(store.is_empty());
    }

    // ── SeenKeys ─────────────────────────────────────────────────────────────

    #[test]
    fn seen_keys_first_insert_counts_duplicate_does_not() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = SeenKeys::load(dir.path().join("seen.json"), 100);
        assert!(seen.insert("msg_1:req_1")); // first sight → count
        assert!(!seen.insert("msg_1:req_1")); // duplicate → skip
        assert!(seen.insert("msg_2:req_2")); // different response → count
        assert_eq!(seen.len(), 2);
    }

    #[test]
    fn seen_keys_roundtrips_through_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seen.json");
        let mut seen = SeenKeys::load(&path, 100);
        seen.insert("a");
        seen.insert("b");
        seen.save().unwrap();

        let reloaded = SeenKeys::load(&path, 100);
        assert!(reloaded.contains("a"));
        assert!(reloaded.contains("b"));
        assert!(!reloaded.contains("c"));
        assert_eq!(reloaded.len(), 2);
    }

    #[test]
    fn seen_keys_evicts_oldest_beyond_cap() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = SeenKeys::load(dir.path().join("seen.json"), 3);
        for k in ["k1", "k2", "k3", "k4"] {
            assert!(seen.insert(k));
        }
        assert_eq!(seen.len(), 3);
        assert!(!seen.contains("k1")); // oldest evicted
        assert!(seen.contains("k4"));
        // Eviction also applies on load (cap can shrink between versions).
        seen.save().unwrap();
        let reloaded = SeenKeys::load(dir.path().join("seen.json"), 2);
        assert_eq!(reloaded.len(), 2);
        assert!(!reloaded.contains("k2"));
        assert!(reloaded.contains("k3") && reloaded.contains("k4"));
    }

    #[test]
    fn seen_keys_missing_file_is_empty_not_error() {
        let dir = tempfile::tempdir().unwrap();
        let seen = SeenKeys::load(dir.path().join("does-not-exist.json"), 10);
        assert!(seen.is_empty());
    }

    #[test]
    fn seen_keys_append_log_replays_and_compacts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seen.json");
        let log = dir.path().join("seen.json.log");
        let mut seen = SeenKeys::load(&path, 100);
        seen.insert("a");
        seen.save().unwrap();
        assert!(!seen.has_pending());
        seen.insert("b");
        seen.insert("c");
        assert!(seen.has_pending());
        seen.append_pending(10).unwrap();
        assert!(!seen.has_pending());
        // Array still holds only the compacted key; the log holds the rest.
        let h = |k: &str| format!("{:032x}", seen_key_hash(k));
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            format!(r#"["{}"]"#, h("a"))
        );
        assert_eq!(
            std::fs::read_to_string(&log).unwrap(),
            format!("{}\n{}\n", h("b"), h("c"))
        );
        let reloaded = SeenKeys::load(&path, 100);
        assert_eq!(reloaded.len(), 3);
        assert!(reloaded.contains("a") && reloaded.contains("b") && reloaded.contains("c"));

        // Past the compaction threshold the whole set is rewritten, log gone.
        let mut seen = reloaded;
        seen.insert("d");
        seen.append_pending(2).unwrap();
        assert!(!log.exists());
        let reloaded = SeenKeys::load(&path, 100);
        assert_eq!(reloaded.len(), 4);
        // Nothing pending → no-op, no log created.
        let mut seen = reloaded;
        seen.append_pending(2).unwrap();
        assert!(!log.exists());
    }

    #[test]
    fn parse_claude_is_lenient_like_the_dom_lookups_were() {
        // Odd value types read as absent/0 instead of failing the line.
        let l = r#"{"type":"assistant","timestamp":7,"message":{"id":"m","model":"o\u0070us","stop_reason":null,"usage":{"input_tokens":1.5,"output_tokens":"9","cache_read_input_tokens":4,"server_tool_use":{"web_search_requests":0}},"content":[{"type":"text","text":"\"usage\""}]}}"#;
        let p = parse_claude_line(l).unwrap();
        assert_eq!(p.usage.model, "opus", "escaped strings still parse");
        assert_eq!(
            (p.usage.input, p.usage.output, p.usage.cache_read),
            (0, 0, 4)
        );
        assert_eq!(p.timestamp, None);
        assert!(!p.complete);
        assert_eq!(p.dedup_key.as_deref(), Some("m:"));
        // Non-assistant / non-object usage / prefilter misses → None.
        assert!(parse_claude_line(r#"{"type":"user","message":{"usage":{}}}"#).is_none());
        assert!(parse_claude_line(r#"{"type":"assistant","message":{"usage":3}}"#).is_none());
        assert!(parse_claude_line(r#"{"type":"assistant","message":{}}"#).is_none());
        assert!(parse_claude_line(r#"{"type":"assistant","message":{"usage":null}}"#).is_none());
    }

    #[test]
    fn seen_keys_load_legacy_raw_keys_and_mixed_log() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("seen.json");
        // Pre-hash daemons wrote raw keys (array + log); both still dedup.
        std::fs::write(&path, r#"["msg_a:req_a","msg_b:req_b"]"#).unwrap();
        std::fs::write(dir.path().join("seen.json.log"), "msg_c:req_c\n").unwrap();
        let mut seen = SeenKeys::load(&path, 100);
        assert_eq!(seen.len(), 3);
        assert!(!seen.insert("msg_a:req_a"));
        assert!(!seen.insert("msg_c:req_c"));
        assert!(seen.insert("msg_d:req_d"));
        // Rewritten hashed, reloads to the same set.
        seen.save().unwrap();
        let reloaded = SeenKeys::load(&path, 100);
        assert_eq!(reloaded.len(), 4);
        for k in ["msg_a:req_a", "msg_b:req_b", "msg_c:req_c", "msg_d:req_d"] {
            assert!(reloaded.contains(k), "{k}");
        }
    }

    /// Perf guard (U5): 100k keys — the live cap — must stay a few MB. The
    /// old `HashSet<String>` + `VecDeque<String>` pair held ~20 MB.
    #[test]
    fn seen_keys_100k_stays_under_4_mib() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = SeenKeys::load(dir.path().join("seen.json"), 100_000);
        for i in 0..120_000u32 {
            seen.insert(&format!(
                "msg_01E4yhe7M5khxwmKQS61Xo{i:06}:req_011Cc8ZRRT49B3TGoQ17x1HR"
            ));
            if i % 1_000 == 999 {
                seen.append_pending(usize::MAX / 2).unwrap(); // a scan's persist
            }
        }
        assert!((100_000..=100_000 + 100_000 / 16).contains(&seen.len()));
        assert!(seen.contains("msg_01E4yhe7M5khxwmKQS61Xo119999:req_011Cc8ZRRT49B3TGoQ17x1HR"));
        let bytes = seen.approx_heap_bytes();
        assert!(bytes < 4 * 1024 * 1024, "SeenKeys holds {bytes} B");
    }

    #[test]
    fn cursor_persist_appends_then_compacts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("cur.json");
        let log = dir.path().join("cur.json.log");
        let mut c = CursorStore::load(&path);
        c.set(Path::new("/a"), 5);
        c.set(Path::new("/b"), 9);
        c.save().unwrap();
        assert!(!c.is_dirty());
        // Nothing moved → no write at all.
        c.persist(10, |_, o| o).unwrap();
        assert!(!log.exists());
        // One cursor moved → one appended line, array untouched.
        c.set(Path::new("/a"), 7);
        c.persist(10, |_, o| o).unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "/a\t7\n");
        // A floor is applied to what hits disk, not to memory.
        c.set(Path::new("/b"), 20);
        c.persist(10, |k, o| if k == "/b" { 12 } else { o })
            .unwrap();
        assert_eq!(c.get(Path::new("/b")), Some(20));
        let r = CursorStore::load(&path);
        assert_eq!(r.get(Path::new("/a")), Some(7));
        assert_eq!(r.get(Path::new("/b")), Some(12));
        // A torn final line is ignored.
        std::fs::OpenOptions::new()
            .append(true)
            .open(&log)
            .and_then(|mut f| std::io::Write::write_all(&mut f, b"/a\t9"))
            .unwrap();
        assert_eq!(CursorStore::load(&path).get(Path::new("/a")), Some(7));
        // Removal forces a compaction: log gone, JSON is the whole truth.
        c.retain(|k| k != "/a");
        c.persist(10, |_, o| o).unwrap();
        assert!(!log.exists());
        let r = CursorStore::load(&path);
        assert_eq!(r.len(), 1);
        assert_eq!(r.get(Path::new("/b")), Some(20));
    }

    #[test]
    fn cursor_set_if_changed_and_retain() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = CursorStore::load(dir.path().join("cur.json"));
        assert!(c.set_if_changed(Path::new("/a"), 5));
        assert!(!c.set_if_changed(Path::new("/a"), 5));
        assert!(c.set_if_changed(Path::new("/a"), 6));
        c.set(Path::new("/b"), 1);
        assert_eq!(c.retain(|k| k != "/b"), 1);
        assert_eq!(c.keys().collect::<Vec<_>>(), vec!["/a"]);
    }

    #[test]
    fn codex_counter_store_o1_lru_evicts_lru_and_preserves_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("codex.json");
        let usage = |input: u64| ParsedUsage {
            model: "gpt-5".into(),
            input,
            output: 10,
            cache_read: 0,
            cache_write: 0,
        };
        let mut store = CodexCounterStore::load(&path, 2);
        store.seed("s1", &usage(100));
        store.seed("s2", &usage(200));
        // Touch s1 via apply so s2 becomes the LRU entry.
        assert!(store.apply("s1", &usage(150)).is_some());
        store.seed("s3", &usage(300));
        assert!(!store.contains("s2"), "s2 should be evicted as LRU");
        assert!(store.contains("s1"));
        assert!(store.contains("s3"));
        store.save().unwrap();

        let reloaded = CodexCounterStore::load(&path, 2);
        assert_eq!(reloaded.len(), 2);
        assert!(reloaded.contains("s1"));
        assert!(reloaded.contains("s3"));
        assert_eq!(reloaded.lru.ordered_keys(), vec!["s1", "s3"]);
    }

    #[test]
    fn seen_keys_dirty_chunks_only_emit_mutated_and_evicted_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = SeenKeys::load(dir.path().join("seen.json"), 600);
        for i in 0..520 {
            assert!(seen.insert(&format!("msg_{i}:req_{i}")));
        }
        seen.checkpoint_committed();
        assert!(!seen.has_pending());
        // One new insert touches ONLY chunk 2 (520 / 256 == 2).
        assert!(seen.insert("msg_520:req_520"));
        let (off, chunks) = seen.take_dirty_chunks();
        assert_eq!(off, None);
        assert_eq!(chunks.len(), 1);
        assert_eq!(chunks[0].0, 2);
        assert_eq!(chunks[0].1.as_ref().unwrap().len(), 9);
        assert!(!seen.has_pending() || !seen.pending.is_empty());
        seen.checkpoint_committed();
        assert!(!seen.has_pending());
        // Insert enough to trigger FIFO eviction past cap + slack (600 + 37 = 637).
        for i in 521..700 {
            seen.insert(&format!("msg_{i}:req_{i}"));
        }
        let (off, chunks) = seen.dirty_checkpoint_chunks();
        assert!(off.is_some_and(|o| o > 0));
        assert!(chunks.iter().any(|(_, v)| v.is_some()));
        // Reconstruct via full checkpoint and verify restored membership matches.
        let full = seen.checkpoint();
        let mut restored = SeenKeys::load(dir.path().join("seen2.json"), 600);
        restored.restore_checkpoint(full).unwrap();
        assert_eq!(restored.len(), seen.len());
        assert!(restored.contains("msg_699:req_699"));
        assert!(!restored.contains("msg_0:req_0"));
    }

    #[test]
    fn folder_and_codex_load_legacy_order_and_emit_dirty_entries_without_order() {
        // Legacy ResponseFolder with 2-tuple entries and monolithic `order` array.
        let legacy_folder = serde_json::json!({
            "cap": 2,
            "recent": {
                "k1": [{"model":"claude","input":1,"output":2,"cache_read":0,"cache_write":0}, "2026-01-01T00:00:00Z"],
                "k2": [{"model":"claude","input":3,"output":4,"cache_read":0,"cache_write":0}, "2026-01-01T00:01:00Z"]
            },
            "order": ["k1", "k2"]
        });
        let mut folder: ResponseFolder = serde_json::from_value(legacy_folder).unwrap();
        let (clear_legacy, dirty) = folder.dirty_checkpoint_entries();
        assert!(clear_legacy);
        assert!(dirty.is_empty());
        folder.remember(
            "k3",
            &ClaudeLine {
                usage: ParsedUsage {
                    model: "claude".into(),
                    input: 5,
                    output: 6,
                    ..Default::default()
                },
                dedup_key: Some("k3".into()),
                timestamp: Some("2026-01-01T00:02:00Z".into()),
                cache_write_1h: 0,
                complete: true,
            },
        );
        let (_, dirty) = folder.dirty_checkpoint_entries();
        // k3 inserted, k1 evicted (FIFO via legacy order).
        assert!(dirty.iter().any(|(k, v)| *k == "k3" && v.is_some()));
        assert!(dirty.iter().any(|(k, v)| *k == "k1" && v.is_none()));
        // Serialized form omits monolithic `order` and round-trips via seq.
        let ser = serde_json::to_value(&folder).unwrap();
        assert!(ser.get("order").is_none());
        let restored: ResponseFolder = serde_json::from_value(ser).unwrap();
        assert_eq!(
            restored.order.iter().cloned().collect::<Vec<_>>(),
            vec!["k2", "k3"]
        );

        // Legacy CodexCounterStore with monolithic `order` array.
        let dir = tempfile::tempdir().unwrap();
        let mut codex = CodexCounterStore::load(dir.path().join("c.json"), 2);
        codex
            .restore_checkpoint(serde_json::json!({
                "counters": {
                    "s1": {"input": 10, "output": 1, "cache_read": 0, "cache_write": 0},
                    "s2": {"input": 20, "output": 2, "cache_read": 0, "cache_write": 0}
                },
                "order": ["s2", "s1"]
            }))
            .unwrap();
        let (clear_order, _) = codex.dirty_checkpoint_entries();
        assert!(clear_order);
        codex.seed(
            "s3",
            &ParsedUsage {
                model: "gpt-5".into(),
                input: 30,
                output: 3,
                ..Default::default()
            },
        );
        let (_, dirty) = codex.dirty_checkpoint_entries();
        // s2 was oldest in legacy order, so s2 is evicted and s3 is inserted.
        assert!(dirty.iter().any(|(k, v)| *k == "s3" && v.is_some()));
        assert!(dirty.iter().any(|(k, v)| *k == "s2" && v.is_none()));
        let cp = codex.checkpoint();
        assert!(cp.get("order").is_none());
        let mut restored_codex = CodexCounterStore::load(dir.path().join("c2.json"), 2);
        restored_codex.restore_checkpoint(cp).unwrap();
        assert_eq!(restored_codex.lru.ordered_keys(), vec!["s1", "s3"]);
    }

    #[test]
    fn parse_codex_record_prefilters_and_parses_single_pass() {
        assert!(parse_codex_record(
            r#"{"type":"response_item","payload":{"type":"function_call_output","output":"huge"}}"#
        )
        .is_none());
        let turn = parse_codex_record(
            r#"{"timestamp":"2026-12-15T10:00:00Z","type":"turn_context","payload":{"model":"gpt-5.4"}}"#,
        )
        .unwrap();
        assert_eq!(turn.model.as_deref(), Some("gpt-5.4"));
        assert!(turn.usage.is_none());
        assert_eq!(
            parse_codex_model_line(r#"{"type":"turn_context","payload":{"model":"gpt-5.4"}}"#)
                .as_deref(),
            Some("gpt-5.4")
        );
        let tc = parse_codex_record(
            r#"{"timestamp":"2026-12-15T10:01:00Z","type":"event_msg","payload":{"type":"token_count","info":{"total_token_usage":{"input_tokens":1000,"cached_input_tokens":700,"output_tokens":50}}}}"#,
        )
        .unwrap();
        assert_eq!(tc.timestamp.as_deref(), Some("2026-12-15T10:01:00Z"));
        let u = tc.usage.unwrap();
        assert_eq!((u.input, u.output, u.cache_read), (300, 50, 700));
    }

    #[test]
    fn perf_guard_seen_keys_dirty_chunk_payload_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let mut seen = SeenKeys::load(dir.path().join("seen.json"), 10_000);
        for i in 0..5_000usize {
            seen.insert(&format!("msg_{i:05}:req_{i:05}"));
        }
        seen.checkpoint_committed();

        // Adding 1 new key among 5,000 existing keys must emit <= 2 dirty chunks
        // and serialize <= 32 KiB (vs full O(N) snapshot).
        assert!(seen.insert("msg_05000:req_05000"));
        let (_off, chunks) = seen.take_dirty_chunks();
        assert!(
            chunks.len() <= 2,
            "1-key delta must dirty <= 2 chunks, got {}",
            chunks.len()
        );
        let payload_bytes = serde_json::to_vec(&chunks).unwrap().len();
        assert!(
            payload_bytes <= 32 * 1024,
            "1-key dirty chunk payload {payload_bytes} B exceeded 32 KiB cap"
        );
    }
}
