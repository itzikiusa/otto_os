//! Remaining subscription allowance per provider login (`GET /usage/limits`).
//!
//! One row per login Otto knows: the CLI's own default home (`~/.codex`,
//! `~/.claude`, every `~/.claude-*`) for root, and each Otto subscription
//! profile (`<data_dir>/provider-accounts/<id>`) for its owner. Keep one
//! normalized reading for stale fallback, excluding opt-in checks (snapshots).
//!   * Codex: live limits from `codex app-server` (`account/rateLimits/read`,
//!     cached for five minutes per `CODEX_HOME` in [`codex`], spending zero
//!     tokens and never reading `auth.json`), falling back seamlessly to the
//!     newest `token_count` line of local rollout `.jsonl` files ([`scan`]);
//!   * Claude Code: it writes no plan limits to disk. Its rows come from an
//!     in-memory store ([`claude`]) fed by the `rate_limit_event` frames of
//!     structured Claude sessions and, only for a login whose owner turned on
//!     "Check with Anthropic", by that login's own CLI answering `get_usage`
//!     ([`cli`], [`logins`]). Otto never reads a login token;
//!   * Antigravity and Grok: no local source, so Otto asks each installed CLI
//!     ([`probes`]: `agy -p /usage`, grok's ACP `_x.ai/billing`), cached for
//!     five minutes. [`refresh_cli_limits`] runs before the rows are built.
//!
//! A snapshot older than [`STALE_AFTER_SECS`] is `stale`, and a window whose
//! reset time has passed since the snapshot drops its percent (it reset; the
//! file says nothing about use after that), so an old percent is never shown
//! as current.

mod claude;
mod cli;
mod codex;
mod logins;
mod pace;
mod probes;
pub mod recovery;
mod scan;
mod snapshots;
pub use claude::claude_config_dir;
pub use logins::{
    run_claude_check, run_claude_check_filtered, set_claude_check, set_claude_check_filtered,
    ClaudeCheckReq, ClaudeRunReq,
};
pub use probes::refresh as refresh_cli_limits;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use chrono::{DateTime, Utc};
use otto_core::provider_accounts::ProviderAccount;
use otto_core::Id;
use otto_state::provider_accounts::ProviderAccountsRepo;
use otto_state::DbPool;
use otto_transcript::limits::{LimitCredits, LimitSnapshot};
use otto_transcript::roots::{home_dir, RootKind, RootsEnv};
use serde::Serialize;

static WRITE_GEN: AtomicU64 = AtomicU64::new(0);

/// Monotonic generation bumped on any Claude rate-limit event or active check
/// mutation, so HTTP-layer response caches invalidate immediately on write.
pub fn write_generation() -> u64 {
    WRITE_GEN.load(Ordering::Acquire)
}

pub(crate) fn bump_write_generation() {
    WRITE_GEN.fetch_add(1, Ordering::Release);
    response_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
}

const RESPONSE_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(15);
type LimitsCacheKey = (String, bool);
type LimitsCacheEntry = (std::time::Instant, PathBuf, u64, u64, LimitsResp);

static RESPONSE_CACHE: std::sync::OnceLock<
    std::sync::Mutex<HashMap<LimitsCacheKey, LimitsCacheEntry>>,
> = std::sync::OnceLock::new();

fn response_cache() -> &'static std::sync::Mutex<HashMap<LimitsCacheKey, LimitsCacheEntry>> {
    RESPONSE_CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Query params for `GET /usage/limits`. Accepts `refresh=1` or `refresh=true`.
#[derive(Debug, Default, serde::Deserialize)]
pub struct LimitsQuery {
    pub refresh: Option<String>,
}

impl LimitsQuery {
    pub fn force_refresh(&self) -> bool {
        self.refresh
            .as_deref()
            .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    }
}

pub fn invalidate_response_cache() {
    response_cache()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clear();
    scan::invalidate_cache();
    codex::invalidate_cache();
}

pub fn cached_response(
    user_id: &str,
    is_root: bool,
    data_dir: &Path,
    provider_rev: u64,
) -> Option<LimitsResp> {
    let write_gen = write_generation();
    let guard = response_cache().lock().unwrap_or_else(|e| e.into_inner());
    let (at, dir, rev, gen, resp) = guard.get(&(user_id.to_string(), is_root))?;
    (at.elapsed() < RESPONSE_CACHE_TTL
        && dir == data_dir
        && *rev == provider_rev
        && *gen == write_gen)
        .then(|| resp.clone())
}

pub fn store_cached_response(
    user_id: &str,
    is_root: bool,
    data_dir: &Path,
    provider_rev: u64,
    write_gen: u64,
    resp: &LimitsResp,
) {
    let mut guard = response_cache().lock().unwrap_or_else(|e| e.into_inner());
    let key = (user_id.to_string(), is_root);
    if resp.save_pending
        || write_gen != write_generation()
        || guard
            .get(&key)
            .is_some_and(|(_, dir, rev, generation, current)| {
                dir == data_dir
                    && *rev == provider_rev
                    && *generation == write_gen
                    && current.generated_at > resp.generated_at
            })
    {
        return;
    }
    if guard.len() > 64 {
        guard.retain(|_, (at, ..)| at.elapsed() < RESPONSE_CACHE_TTL);
    }
    guard.insert(
        key,
        (
            std::time::Instant::now(),
            data_dir.to_path_buf(),
            provider_rev,
            write_gen,
            resp.clone(),
        ),
    );
}

/// PASSIVE capture: record one `rate_limit_event` and bump
/// [`write_generation`] when a window was recorded.
pub fn record_claude_rate_limit(
    config_dir: Option<&Path>,
    event: &serde_json::Value,
    observed_at: DateTime<Utc>,
) -> bool {
    let recorded = claude::record_claude_rate_limit(config_dir, event, observed_at);
    if recorded {
        bump_write_generation();
    }
    recorded
}

/// [`record_claude_rate_limit`] from a raw stdout line.
pub fn record_claude_line(
    config_dir: Option<&Path>,
    line: &str,
    observed_at: DateTime<Utc>,
) -> bool {
    let recorded = claude::record_claude_line(config_dir, line, observed_at);
    if recorded {
        bump_write_generation();
    }
    recorded
}

/// A snapshot older than this is reported `stale`: Codex refreshes it on
/// every turn, and use from elsewhere (another Mac, the web) is invisible
/// until the next local turn.
pub const STALE_AFTER_SECS: i64 = 30 * 60;

/// Why a Claude row has no numbers (check off, no session reported any).
pub const CLAUDE_REASON: &str = "Claude Code does not write its plan limits to disk. Otto shows them once a structured Claude session reports them, or when Check with Anthropic is on for this login.";
/// Why an Antigravity row has no numbers before agy first answered.
pub const AGY_REASON: &str = "Otto has not heard back from agy yet.";

/// `GET /usage/limits`.
#[derive(Debug, Clone, Serialize)]
pub struct LimitsResp {
    pub accounts: Vec<AccountLimits>,
    pub generated_at: DateTime<Utc>,
    pub stale_after_secs: i64,
    /// The latest passive readings could not be written to local storage.
    pub save_pending: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LimitStatus {
    /// A fresh snapshot.
    Ok,
    /// A snapshot older than [`STALE_AFTER_SECS`].
    Stale,
    /// No snapshot; `reason` says why.
    Unknown,
}

/// One provider login.
#[derive(Debug, Clone, Serialize)]
pub struct AccountLimits {
    /// Stable row key (`codex:default`, `codex:account:<id>`, `claude:~/.claude-work`).
    pub key: String,
    /// `codex` | `claude` | `agy` | `grok`.
    pub provider: String,
    /// The Otto subscription profile, when the row is one.
    pub account_id: Option<Id>,
    pub label: String,
    /// `default` (the CLI's own home) | `config_dir` (`~/.claude-*`) | `account`.
    pub source: String,
    pub status: LimitStatus,
    /// Why there are no numbers (`unknown`), or why a `stale` Codex row's are old.
    pub reason: Option<String>,
    /// As the CLI names it (`pro`, `plus`, …).
    pub plan: Option<String>,
    /// When the CLI saw these numbers.
    pub taken_at: Option<DateTime<Utc>>,
    pub windows: Vec<WindowLimit>,
    pub credits: Option<LimitCredits>,
    /// Set while a window is exhausted (as of `taken_at`).
    pub limit_reached: Option<String>,
    /// Claude rows only: the opt-in "Check with Anthropic" state.
    pub check: Option<ClaudeCheck>,
}

/// The opt-in active check of one Claude login.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ClaudeCheck {
    /// The owner turned it on (off by default).
    pub enabled: bool,
    /// A check is running now.
    pub checking: bool,
    /// When the last check finished.
    pub checked_at: Option<DateTime<Utc>>,
    /// Why the last check failed (while enabled).
    pub error: Option<String>,
}

/// One window of a login's allowance.
#[derive(Debug, Clone, PartialEq, Serialize, serde::Deserialize)]
pub struct WindowLimit {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pace: Option<otto_core::api::QuotaPace>,
    /// Passive Claude events report one window at a time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observed_at: Option<DateTime<Utc>>,
    /// `primary` / `secondary`; `<limit_id>:<slot>` for a model-specific bucket.
    pub id: String,
    /// `5-hour`, `Weekly`, `Monthly`, … (prefixed with a bucket's name).
    pub name: String,
    pub window_minutes: Option<u64>,
    /// `None` once the window reset after the snapshot.
    pub used_percent: Option<f64>,
    pub left_percent: Option<f64>,
    pub resets_at: Option<DateTime<Utc>>,
    /// `resets_at` passed after the snapshot was taken.
    pub reset_since_snapshot: bool,
    /// `false` for a limit the provider lists but does not enforce now
    /// (Claude `limits[].is_active`); the page shows it dimmed.
    pub active: bool,
    /// The provider's own level (`normal`, …) when it sent one.
    pub severity: Option<String>,
}

/// Active provider snapshot from `ProviderRegistry` so `GET /usage/limits`
/// hides disabled providers (e.g. `grok` marked Hidden) and leftover
/// `~/.claude-*` directories whose custom provider was removed or hidden.
#[derive(Debug, Clone, Default)]
pub struct ActiveLimitProviders {
    enabled_slugs: HashSet<String>,
    enabled_families: HashSet<String>,
    claude_tokens: HashSet<String>,
    claude_dir_hints: HashSet<String>,
    explicit_claude_dirs: Vec<std::path::PathBuf>,
    claude_dir_to_slug: Vec<(std::path::PathBuf, String)>,
    claude_norm_to_slug: std::collections::HashMap<String, Option<String>>,
    installed_families: Option<HashSet<String>>,
}

fn record_unambiguous_slug(
    map: &mut std::collections::HashMap<String, Option<String>>,
    key: String,
    slug: &str,
) {
    if key.is_empty() || key == "claude" {
        return;
    }
    match map.get_mut(&key) {
        None => {
            map.insert(key, Some(slug.to_string()));
        }
        Some(Some(existing)) if existing == slug => {}
        Some(slot) => *slot = None,
    }
}

fn norm_alnum(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

impl ActiveLimitProviders {
    /// Build from `(slug, cmd, args, model_family)` tuples of enabled providers.
    pub fn from_specs<'a>(
        specs: impl IntoIterator<Item = (&'a str, &'a str, &'a [String], Option<&'a str>)>,
    ) -> Self {
        Self::from_specs_with_env_in(
            specs
                .into_iter()
                .map(|(slug, cmd, args, family)| (slug, cmd, args, family, None)),
            &home_dir(),
        )
    }

    /// Build from `(slug, cmd, args, model_family, env)` tuples of enabled providers.
    #[allow(clippy::type_complexity)]
    pub fn from_specs_with_env<'a>(
        specs: impl IntoIterator<
            Item = (
                &'a str,
                &'a str,
                &'a [String],
                Option<&'a str>,
                Option<&'a std::collections::BTreeMap<String, String>>,
            ),
        >,
    ) -> Self {
        Self::from_specs_with_env_in(specs, &home_dir())
    }

    /// Testable variant of [`Self::from_specs_with_env`] with an explicit `home`.
    #[allow(clippy::type_complexity)]
    pub fn from_specs_with_env_in<'a>(
        specs: impl IntoIterator<
            Item = (
                &'a str,
                &'a str,
                &'a [String],
                Option<&'a str>,
                Option<&'a std::collections::BTreeMap<String, String>>,
            ),
        >,
        home: &Path,
    ) -> Self {
        let empty_env = std::collections::BTreeMap::new();
        let mut out = Self::default();
        for (slug, cmd, args, family, env_opt) in specs {
            let slug_lc = slug.trim().to_ascii_lowercase();
            if slug_lc.is_empty() {
                continue;
            }
            out.enabled_slugs.insert(slug_lc.clone());
            if let Some(fam) = family.map(str::trim).filter(|f| !f.is_empty()) {
                out.enabled_families.insert(fam.to_ascii_lowercase());
            }
            let cmd_base = cmd
                .split_whitespace()
                .find(|tok| !tok.contains('='))
                .unwrap_or("")
                .rsplit('/')
                .next()
                .unwrap_or("");
            let cmd_lc = cmd_base.to_ascii_lowercase();
            for (prefix, fam) in [
                ("claude", "claude"),
                ("codex", "codex"),
                ("agy", "agy"),
                ("gemini", "agy"),
                ("grok", "grok"),
            ] {
                if slug_lc.starts_with(prefix) || cmd_lc.starts_with(prefix) {
                    out.enabled_families.insert(fam.to_string());
                }
            }
            for tok in cmd
                .split_whitespace()
                .chain(args.iter().map(String::as_str))
            {
                for seg in tok.split(['/', '=', '"', '\'']) {
                    if seg.starts_with(".claude-") {
                        out.claude_dir_hints.insert(seg.to_string());
                        let norm = norm_alnum(seg.trim_start_matches('.'));
                        if !norm.is_empty() && norm != "claude" {
                            out.claude_tokens.insert(norm);
                        }
                    }
                }
            }
            let is_claude = family.is_some_and(|f| f.eq_ignore_ascii_case("claude"))
                || slug_lc.starts_with("claude")
                || cmd_lc.starts_with("claude");
            if is_claude || family.is_none() {
                let env_map = env_opt.unwrap_or(&empty_env);
                if let Some(resolved_dir) =
                    otto_transcript::claude_config::resolve_claude_config_dir(
                        slug,
                        cmd,
                        args,
                        env_map.iter().map(|(k, v)| (k.as_str(), v.as_str())),
                        home,
                    )
                {
                    out.enabled_families.insert("claude".to_string());
                    if let Some(name) = resolved_dir.file_name().and_then(|n| n.to_str()) {
                        if name.starts_with(".claude-") {
                            out.claude_dir_hints.insert(name.to_string());
                            let norm = norm_alnum(name.trim_start_matches('.'));
                            if !norm.is_empty() && norm != "claude" {
                                out.claude_tokens.insert(norm.clone());
                                if slug_lc != "claude" {
                                    record_unambiguous_slug(
                                        &mut out.claude_norm_to_slug,
                                        norm,
                                        &slug_lc,
                                    );
                                }
                            }
                        }
                    }
                    if slug_lc != "claude" {
                        out.claude_dir_to_slug
                            .push((resolved_dir.clone(), slug_lc.clone()));
                    }
                    if !out.explicit_claude_dirs.contains(&resolved_dir) {
                        out.explicit_claude_dirs.push(resolved_dir);
                    }
                }
            }
            if is_claude {
                if slug_lc != "claude" {
                    record_unambiguous_slug(
                        &mut out.claude_norm_to_slug,
                        norm_alnum(&slug_lc),
                        &slug_lc,
                    );
                }
                for candidate in [slug_lc.as_str(), cmd_base] {
                    let norm = norm_alnum(candidate);
                    if !norm.is_empty() && norm != "claude" {
                        out.claude_tokens.insert(norm);
                    }
                }
            }
        }
        out
    }

    /// Restrict CLI-probed providers (`agy`, `grok`) to families whose binary
    /// or shell alias actually resolves on this machine.
    pub fn with_installed_families<I, S>(mut self, families: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.installed_families = Some(
            families
                .into_iter()
                .map(|s| s.into().trim().to_ascii_lowercase())
                .collect(),
        );
        self
    }

    /// Whether the exact provider slug (`"claude"`, `"claudework"`, …) is enabled.
    pub fn is_builtin_slug_enabled(&self, slug: &str) -> bool {
        let t = slug.trim();
        if !t.bytes().any(|b| b.is_ascii_uppercase()) {
            self.enabled_slugs.contains(t)
        } else {
            self.enabled_slugs.contains(&t.to_ascii_lowercase())
        }
    }

    /// Whether any provider in `family` (`"claude"`, `"codex"`, `"agy"`, `"grok"`) is enabled.
    pub fn is_family_enabled(&self, family: &str) -> bool {
        let t = family.trim();
        if !t.bytes().any(|b| b.is_ascii_uppercase()) {
            self.enabled_slugs.contains(t) || self.enabled_families.contains(t)
        } else {
            let lc = t.to_ascii_lowercase();
            self.enabled_slugs.contains(&lc) || self.enabled_families.contains(&lc)
        }
    }

    /// Whether `provider` (`claude`, `codex`, `agy`, `grok`, …) is enabled at the family level.
    pub fn is_enabled(&self, provider: &str) -> bool {
        self.is_family_enabled(provider)
    }

    /// Whether `family`'s CLI is installed/resolvable (defaults to `true` when unset).
    pub fn is_installed(&self, family: &str) -> bool {
        let Some(set) = self.installed_families.as_ref() else {
            return true;
        };
        let t = family.trim();
        if !t.bytes().any(|b| b.is_ascii_uppercase()) {
            set.contains(t)
        } else {
            set.contains(&t.to_ascii_lowercase())
        }
    }

    /// Whether the default `~/.claude` login should be shown: when built-in
    /// `"claude"` is enabled OR a custom provider explicitly points at `default_dir`.
    pub fn is_default_claude_enabled(&self, default_dir: &Path) -> bool {
        self.is_builtin_slug_enabled("claude")
            || self.explicit_claude_dirs.iter().any(|d| d == default_dir)
    }

    /// Explicit/inferred custom `CLAUDE_CONFIG_DIR` paths of enabled providers.
    pub fn explicit_claude_dirs(&self) -> &[std::path::PathBuf] {
        &self.explicit_claude_dirs
    }

    /// Whether a non-default Claude config dir (`~/.claude-*` or
    /// `~/.config/claude`) corresponds to an enabled provider.
    pub fn matches_claude_config_dir(&self, dir: &Path) -> bool {
        if self.explicit_claude_dirs.iter().any(|d| d == dir) {
            return true;
        }
        let Some(name) = dir.file_name().and_then(|n| n.to_str()) else {
            return false;
        };
        if !name.starts_with(".claude-") {
            return self.is_builtin_slug_enabled("claude");
        }
        if self.claude_dir_hints.contains(name) {
            return true;
        }
        let norm = norm_alnum(name.trim_start_matches('.'));
        !norm.is_empty() && norm != "claude" && self.claude_tokens.contains(&norm)
    }

    /// Resolve a recorded `usage_events.provider` label (`"claude-work"`,
    /// `"claude:~/.claude-work"`, `"grok"`, …) to its canonical active slug;
    /// a label nothing matches stays as recorded (lower-cased). Nothing is
    /// hidden: usage a provider recorded stays usage when it is turned off.
    pub fn resolve_usage_provider_in(&self, raw: &str, home: &Path) -> String {
        let trimmed = raw.trim();
        let lc = trimmed.to_ascii_lowercase();
        if self.enabled_slugs.contains(&lc) {
            return lc;
        }
        if let Some(rest) = trimmed
            .strip_prefix("claude:")
            .or_else(|| trimmed.strip_prefix("CLAUDE:"))
            .map(str::trim)
        {
            if !rest.starts_with("account:") {
                let dir = if let Some(rel) = rest.strip_prefix("~/") {
                    home.join(rel)
                } else if rest == "~" {
                    home.to_path_buf()
                } else {
                    std::path::PathBuf::from(rest)
                };
                let mut matched_slug: Option<&str> = None;
                let mut ambiguous = false;
                for (cand, slug) in &self.claude_dir_to_slug {
                    if cand == &dir {
                        match matched_slug {
                            None => matched_slug = Some(slug.as_str()),
                            Some(prev) if prev == slug => {}
                            Some(_) => ambiguous = true,
                        }
                    }
                }
                if let Some(slug) = matched_slug.filter(|_| !ambiguous) {
                    return slug.to_string();
                }
                if let Some(name) = dir.file_name().and_then(|n| n.to_str()) {
                    let norm = norm_alnum(name.trim_start_matches('.'));
                    if let Some(Some(slug)) = self.claude_norm_to_slug.get(&norm) {
                        return slug.clone();
                    }
                }
                return lc;
            }
        }
        if lc.starts_with("claude-") {
            let norm = norm_alnum(&lc);
            if let Some(Some(slug)) = self.claude_norm_to_slug.get(&norm) {
                return slug.clone();
            }
        }
        lc
    }

    pub fn canonicalize_report(&self, report: &mut crate::UsageReport) {
        let mut grouped = crate::UsageSummary {
            models: std::mem::take(&mut report.models),
            daily_models: std::mem::take(&mut report.daily_models),
            sessions: std::mem::take(&mut report.sessions),
            ..Default::default()
        };
        self.canonicalize_summary(&mut grouped);
        report.models = grouped.models;
        report.daily_models = grouped.daily_models;
        report.sessions = grouped.sessions;
        if let Some(rows) = &mut report.unmetered_sessions {
            let home = home_dir();
            for row in rows {
                row.provider = self.resolve_usage_provider_in(&row.provider, &home);
            }
        }
    }

    /// Canonicalize `claude-work` / `claude:<dir>` rows onto their matching
    /// custom provider slug (e.g. `claudework`), merging the rows that meet.
    /// Hides nothing, so "All" stays a superset of "Otto". Linear: rows are
    /// merged through an index (a 180-day window has thousands of rows).
    pub fn canonicalize_summary(&self, summary: &mut crate::UsageSummary) {
        self.canonicalize_summary_in(summary, &home_dir());
    }

    pub fn canonicalize_summary_in(&self, summary: &mut crate::UsageSummary, home: &Path) {
        let canon = |p: &str| self.resolve_usage_provider_in(p, home);
        for session in &mut summary.sessions {
            session.provider = canon(&session.provider);
        }
        summary.providers = merge_rows(
            std::mem::take(&mut summary.providers),
            |r| {
                r.provider = canon(&r.provider);
                r.provider.clone()
            },
            |a, b| {
                for basis in &b.price_bases {
                    if !a.price_bases.contains(basis) {
                        a.price_bases.push(basis.clone());
                    }
                }
                a.events += b.events;
                a.input_tokens += b.input_tokens;
                a.output_tokens += b.output_tokens;
                a.cache_read_tokens += b.cache_read_tokens;
                a.cache_write_tokens += b.cache_write_tokens;
                a.total_tokens += b.total_tokens;
                a.cost_usd = crate::engine::round6(a.cost_usd + b.cost_usd);
            },
        );
        summary
            .providers
            .sort_by_key(|a| std::cmp::Reverse(a.total_tokens));
        summary.models = merge_rows(
            std::mem::take(&mut summary.models),
            |m| {
                m.provider = canon(&m.provider);
                (m.provider.clone(), m.model.clone())
            },
            |a, b| {
                a.pricing.extend_from_slice(&b.pricing);
                a.events += b.events;
                a.input_tokens += b.input_tokens;
                a.output_tokens += b.output_tokens;
                a.cache_read_tokens += b.cache_read_tokens;
                a.cache_write_tokens += b.cache_write_tokens;
                a.total_tokens += b.total_tokens;
                a.cost_usd = crate::engine::round6(a.cost_usd + b.cost_usd);
            },
        );
        summary
            .models
            .sort_by_key(|a| std::cmp::Reverse(a.total_tokens));
        summary.daily_models = merge_rows(
            std::mem::take(&mut summary.daily_models),
            |dm| {
                dm.provider = canon(&dm.provider);
                (dm.day.clone(), dm.provider.clone(), dm.model.clone())
            },
            |a, b| {
                for basis in &b.price_bases {
                    if !a.price_bases.contains(basis) {
                        a.price_bases.push(basis.clone());
                    }
                }
                a.input_tokens += b.input_tokens;
                a.output_tokens += b.output_tokens;
                a.cache_read_tokens += b.cache_read_tokens;
                a.cache_write_tokens += b.cache_write_tokens;
                a.total_tokens += b.total_tokens;
                a.cost_usd = crate::engine::round6(a.cost_usd + b.cost_usd);
            },
        );
    }
}

/// Fold `rows` by `key` (which may rewrite the row first), keeping the first
/// row of each key in place and `add`ing the later ones into it.
fn merge_rows<T, K: std::hash::Hash + Eq>(
    rows: Vec<T>,
    mut key: impl FnMut(&mut T) -> K,
    add: impl Fn(&mut T, &T),
) -> Vec<T> {
    let mut at: std::collections::HashMap<K, usize> =
        std::collections::HashMap::with_capacity(rows.len());
    let mut out: Vec<T> = Vec::with_capacity(rows.len());
    for mut row in rows {
        match at.entry(key(&mut row)) {
            std::collections::hash_map::Entry::Occupied(i) => add(&mut out[*i.get()], &row),
            std::collections::hash_map::Entry::Vacant(v) => {
                v.insert(out.len());
                out.push(row);
            }
        }
    }
    out
}

/// Every login `user_id` may see, with its newest limits. Root also sees the
/// machine's default CLI homes. Filesystem work runs on the blocking pool.
pub async fn remaining_limits(
    pool: &DbPool,
    user_id: &Id,
    is_root: bool,
    data_dir: &Path,
) -> otto_core::Result<LimitsResp> {
    remaining_limits_filtered(pool, user_id, is_root, data_dir, None).await
}

/// When `provider`'s exhausted plan window resets, from a limits answer: the
/// login's row (`<provider>:account:<id>` for a named account, then
/// `claude:<config dir>`, then `<provider>:default`), and in it the latest
/// `resets_at` among the windows with nothing left — or the window
/// `limit_reached` names. `None` when Otto does not know.
pub fn reset_for(
    resp: &LimitsResp,
    provider: &str,
    account_id: Option<&str>,
    claude_dir: Option<&str>,
) -> Option<DateTime<Utc>> {
    let row = resp.accounts.iter().find(|a| {
        if let Some(id) = account_id {
            a.key == format!("{provider}:account:{id}")
        } else if let Some(dir) = claude_dir {
            a.key == format!("claude:{dir}")
        } else {
            a.provider == provider && a.source == "default"
        }
    })?;
    row.windows
        .iter()
        .filter(|w| w.active && !w.reset_since_snapshot)
        .filter(|w| w.left_percent == Some(0.0) || row.limit_reached.as_deref() == Some(&w.id))
        .filter_map(|w| w.resets_at)
        .max()
}

/// [`remaining_limits`] scoped to the providers currently enabled in Settings.
pub async fn remaining_limits_filtered(
    pool: &DbPool,
    user_id: &Id,
    is_root: bool,
    data_dir: &Path,
    active: Option<&ActiveLimitProviders>,
) -> otto_core::Result<LimitsResp> {
    collect_limits(pool, user_id, is_root, data_dir, active, true).await
}

/// Admission must never launch a CLI, enable a check, or promote a historical
/// reading to live status. Use the same normalisation as the Usage page.
pub async fn local_limits(
    pool: &DbPool,
    root: &Id,
    data_dir: &Path,
    active: &ActiveLimitProviders,
) -> otto_core::Result<Vec<AccountLimits>> {
    Ok(
        collect_limits(pool, root, true, data_dir, Some(active), false)
            .await?
            .accounts,
    )
}

async fn collect_limits(
    pool: &DbPool,
    user_id: &Id,
    is_root: bool,
    data_dir: &Path,
    active: Option<&ActiveLimitProviders>,
    refresh: bool,
) -> otto_core::Result<LimitsResp> {
    let accounts = ProviderAccountsRepo::new(pool.clone())
        .list(user_id)
        .await?;
    let checks = logins::load_checks(pool).await;
    let env = RootsEnv::from_process();
    if refresh
        && !env.isolated
        && env.explicit.is_none()
        && active.is_none_or(|a| a.is_enabled("codex"))
    {
        let homes_base = data_dir.join("provider-accounts");
        let profile_homes: Vec<PathBuf> = accounts
            .iter()
            .filter(|a| a.provider == "codex")
            .filter_map(|a| otto_core::paths::safe_component(&a.id))
            .map(|id| homes_base.join(id))
            .filter(|dir| dir.is_dir())
            .collect();
        if !profile_homes.is_empty() {
            if let Some(program) = codex::last_program() {
                let force = codex::take_force_refresh_profiles();
                codex::refresh_homes(&program, &profile_homes, force).await;
            }
        }
    }
    let data_dir = data_dir.to_path_buf();
    let active = active.cloned();
    let readings = probes::readings();
    let codex_readings = codex::readings();
    let now = Utc::now();
    // Isolated and custom transcript fixtures must never see default-home data.
    let homes = (refresh && !env.is_overridden(Some(&data_dir))).then(|| {
        let home = home_dir();
        (env.default_codex_root(&home), home)
    });
    let snapshot_dir = data_dir.clone();
    let codex_root = env.default_codex_root(&home_dir());
    let mut rows = tokio::task::spawn_blocking(move || {
        build_filtered(
            &accounts,
            is_root,
            &data_dir,
            &home_dir(),
            &env,
            &checks,
            &readings,
            &codex_readings,
            now,
            active.as_ref(),
        )
    })
    .await
    .map_err(|e| otto_core::Error::Internal(format!("read provider limits: {e}")))?;
    let mut save_pending = false;
    if let Some((codex, home)) = homes {
        if let Err(error) =
            snapshots::retain_readings(pool, user_id, &snapshot_dir, &codex, &home, &mut rows, now)
                .await
        {
            tracing::warn!(%error, "could not retain plan readings");
            save_pending = true;
        }
    }
    pace::observe(&snapshot_dir, &codex_root, user_id, &mut rows, now);
    Ok(LimitsResp {
        save_pending,
        accounts: rows,
        generated_at: now,
        stale_after_secs: STALE_AFTER_SECS,
    })
}

/// The rows, in display order: Codex, Claude, Antigravity, Grok, Muse; within each
/// the default login, `~/.claude-*` dirs, then profiles by label.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn build(
    accounts: &[ProviderAccount],
    is_root: bool,
    data_dir: &Path,
    home: &Path,
    env: &RootsEnv,
    checks: &logins::Checks,
    readings: &probes::Readings,
    now: DateTime<Utc>,
) -> Vec<AccountLimits> {
    build_filtered(
        accounts,
        is_root,
        data_dir,
        home,
        env,
        checks,
        readings,
        &Default::default(),
        now,
        None,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_filtered(
    accounts: &[ProviderAccount],
    is_root: bool,
    data_dir: &Path,
    home: &Path,
    env: &RootsEnv,
    checks: &logins::Checks,
    readings: &probes::Readings,
    codex_readings: &codex::CodexReadings,
    now: DateTime<Utc>,
    active: Option<&ActiveLimitProviders>,
) -> Vec<AccountLimits> {
    let roots = is_root.then(|| env.discover(home, data_dir));
    let mut rows: Vec<AccountLimits> = logins::claude_logins_filtered(
        accounts,
        is_root,
        data_dir,
        home,
        env,
        active,
        roots.as_ref(),
    )
    .iter()
    .map(|login| logins::claude_row(login, checks.contains(&login.key), now))
    .collect();
    if let Some(roots) = roots.as_ref() {
        if active.is_none_or(|a| a.is_enabled("codex")) {
            let codex: Vec<_> = roots
                .codex
                .iter()
                .filter(|r| {
                    r.kind != RootKind::Account
                        && (r.dir.is_dir()
                            || codex_readings
                                .get(&codex::home_for_sessions(&r.dir))
                                .is_some_and(|rd| {
                                    rd.answer.as_ref().is_ok_and(|p| p.main.is_some())
                                }))
                })
                .collect();
            for (i, root) in codex.iter().enumerate() {
                let key = if i == 0 {
                    "codex:default".to_string()
                } else {
                    format!("codex:{}", tilde(&root.dir, home))
                };
                let label = if i == 0 {
                    "Default Codex login".to_string()
                } else {
                    tilde(root.dir.parent().unwrap_or(&root.dir), home)
                };
                let home_key = codex::home_for_sessions(&root.dir);
                rows.push(codex_row(
                    key,
                    None,
                    label,
                    "default",
                    &root.dir,
                    codex_readings.get(&home_key),
                    now,
                ));
            }
        }
        if active.is_none_or(|a| {
            a.is_enabled("agy") && (readings.contains_key("agy") || a.is_installed("agy"))
        }) && roots
            .agy
            .iter()
            .any(|r| r.kind != RootKind::Account && r.dir.is_dir())
        {
            rows.push(match readings.get("agy") {
                Some(r) => probes::agy_row(r, now),
                None => unknown_row(
                    "agy:default".into(),
                    "agy",
                    None,
                    probes::AGY_LABEL.into(),
                    "default",
                    AGY_REASON,
                ),
            });
        }
        // A reading is shown only when `grok` is enabled in Settings (hiding
        // `grok` immediately drops any cached reading from earlier in the run).
        if active.is_none_or(|a| a.is_enabled("grok") && a.is_installed("grok")) {
            if let Some(r) = readings.get("grok") {
                rows.push(probes::grok_row(r, now));
            }
        }
        if active.is_none_or(|a| a.is_enabled("muse") && a.is_installed("muse")) {
            if let Some(r) = readings.get("muse") {
                rows.push(probes::muse_row(r, now));
            }
        }
    }
    if active.is_none_or(|a| a.is_enabled("codex")) {
        let homes = data_dir.join("provider-accounts");
        for account in accounts {
            let Some(id) = otto_core::paths::safe_component(&account.id) else {
                continue;
            };
            let key = format!("{}:account:{id}", account.provider);
            if account.provider == "codex" {
                let acc_home = homes.join(id);
                let sessions = acc_home.join("sessions");
                rows.push(codex_row(
                    key,
                    Some(account.id.clone()),
                    account.label.clone(),
                    "account",
                    &sessions,
                    codex_readings.get(&acc_home),
                    now,
                ));
            }
        }
    }
    rows.sort_by_key(|r| (provider_rank(&r.provider), source_rank(&r.source)));
    rows
}

fn provider_rank(p: &str) -> u8 {
    match p {
        "codex" => 0,
        "claude" => 1,
        "agy" => 2,
        _ => 3,
    }
}

fn source_rank(s: &str) -> u8 {
    match s {
        "default" => 0,
        "config_dir" => 1,
        _ => 2,
    }
}

/// `dir` with the home prefix shown as `~`.
pub(crate) fn tilde(dir: &Path, home: &Path) -> String {
    match dir.strip_prefix(home) {
        Ok(rest) => format!("~/{}", rest.display()),
        Err(_) => dir.display().to_string(),
    }
}

pub(crate) fn unknown_row(
    key: String,
    provider: &str,
    account_id: Option<Id>,
    label: String,
    source: &str,
    reason: &str,
) -> AccountLimits {
    AccountLimits {
        key,
        provider: provider.into(),
        account_id,
        label,
        source: source.into(),
        status: LimitStatus::Unknown,
        reason: Some(reason.into()),
        plan: None,
        taken_at: None,
        windows: Vec::new(),
        credits: None,
        limit_reached: None,
        check: None,
    }
}

fn codex_row(
    key: String,
    account_id: Option<Id>,
    label: String,
    source: &str,
    sessions: &Path,
    live: Option<&codex::CodexReading>,
    now: DateTime<Utc>,
) -> AccountLimits {
    let found = scan::latest_cached(sessions);
    let live_err = live.and_then(|r| r.answer.as_ref().err());
    let live_parsed = live
        .and_then(|r| r.answer.as_ref().ok())
        .filter(|p| p.main.is_some());
    let use_live = match (
        live_parsed.and_then(|p| p.main.as_ref()),
        found.main.as_ref(),
    ) {
        (Some(live_main), Some(rollout_main)) => live_main.taken_at >= rollout_main.taken_at,
        (Some(_), None) => true,
        (None, _) => false,
    };
    let (main, extras): (&LimitSnapshot, &[LimitSnapshot]) = if use_live {
        let lp = live_parsed.expect("checked Some above");
        (lp.main.as_ref().expect("checked Some above"), &lp.extra)
    } else {
        // A refused turn newer than the numbers: the plan is used up until the
        // reset its error named, whatever the last snapshot said.
        let hit = found
            .limit_hit
            .filter(|h| found.main.as_ref().is_none_or(|m| h.at > m.taken_at));
        let Some(main) = found.main.as_ref() else {
            if let Some(
                h @ scan::LimitHit {
                    resets_at: Some(_), ..
                },
            ) = hit
            {
                let stale = (now - h.at).num_seconds() > STALE_AFTER_SECS;
                return AccountLimits {
                    key,
                    provider: "codex".into(),
                    account_id,
                    label,
                    source: source.into(),
                    status: if stale {
                        LimitStatus::Stale
                    } else {
                        LimitStatus::Ok
                    },
                    reason: None,
                    plan: None,
                    taken_at: Some(h.at),
                    windows: vec![limit_hit_window(h, now)],
                    credits: None,
                    limit_reached: Some(LIMIT_HIT.into()),
                    check: None,
                };
            }
            let reason = if hit.is_some() {
                "This login hit its Codex usage limit; new turns wait for the reset."
            } else if !found.any_rollout {
                "No Codex session has run on this login yet. Limits appear after its first turn."
            } else if found.saw_no_limits {
                "This login reports no plan limits (an API key, or a Codex CLI too old to write them)."
            } else {
                "No Codex turn on this login has reported limits yet."
            };
            let reason = match live_err {
                Some(e) => format!("{} {reason}", live_failed(e)),
                None => reason.to_string(),
            };
            return unknown_row(key, "codex", account_id, label, source, &reason);
        };
        (main, &found.extra)
    };
    let hit = found.limit_hit.filter(|h| h.at > main.taken_at);
    let mut windows = codex_windows(main, None, now);
    for extra in extras {
        // A model bucket older than the main snapshot is from an earlier
        // session; showing it beside fresh numbers would mix two moments.
        if extra.taken_at >= main.taken_at - chrono::Duration::seconds(STALE_AFTER_SECS) {
            let name = extra
                .limit_name
                .clone()
                .or_else(|| extra.limit_id.clone())
                .unwrap_or_default();
            windows.extend(codex_windows(extra, Some(&name), now));
        }
    }
    let mut limit_reached = main.reached.clone();
    if let Some(h) = hit {
        limit_reached = Some(LIMIT_HIT.into());
        // The snapshot shows no exhausted window: the hit's own reset is the
        // only one that says when turns run again.
        let exhausted = windows.iter().any(|w| w.left_percent == Some(0.0));
        if !exhausted && h.resets_at.is_some() {
            windows.push(limit_hit_window(h, now));
        }
    }
    let stale = (now - main.taken_at).num_seconds() > STALE_AFTER_SECS;
    AccountLimits {
        key,
        provider: "codex".into(),
        account_id,
        label,
        source: source.into(),
        status: if stale {
            LimitStatus::Stale
        } else {
            LimitStatus::Ok
        },
        // Old numbers say where they come from, so they never read as the state now.
        reason: stale.then(|| {
            let why = live_err.map_or_else(
                || "Codex has not reported live limits for this login yet.".to_string(),
                |e| live_failed(e),
            );
            format!("{why} These numbers are from its last turn Otto saw; use since then (in Otto, a terminal or another device) is not counted.")
        }),
        plan: main.plan.clone(),
        taken_at: Some(main.taken_at),
        windows,
        credits: main.credits.clone(),
        limit_reached,
        check: None,
    }
}

/// The live `codex app-server` check's failure as a sentence.
fn live_failed(e: &str) -> String {
    format!("Live check failed: {}.", e.trim_end_matches('.'))
}

/// `limit_reached` of a row whose newest turn was refused.
const LIMIT_HIT: &str = "usage_limit_exceeded";

/// The refused turn as one used-up window that resets when its error said.
fn limit_hit_window(h: scan::LimitHit, now: DateTime<Utc>) -> WindowLimit {
    let reset = h.resets_at.is_some_and(|r| r <= now);
    let used = (!reset).then_some(100.0);
    WindowLimit {
        pace: None,
        observed_at: Some(h.at),
        id: "usage_limit".into(),
        name: "Usage limit".into(),
        window_minutes: None,
        used_percent: used,
        left_percent: used.map(|_| 0.0),
        resets_at: h.resets_at,
        reset_since_snapshot: reset,
        active: true,
        severity: None,
    }
}

/// The windows of one snapshot as served. `bucket`: a model-specific
/// bucket's name (prefixes the ids and names).
fn codex_windows(s: &LimitSnapshot, bucket: Option<&str>, now: DateTime<Utc>) -> Vec<WindowLimit> {
    let monthly_plan = matches!(s.plan.as_deref(), Some("free" | "go"));
    s.windows
        .iter()
        .map(|w| {
            // No length on record: paid plans use 5-hour + weekly, Free/Go a
            // monthly primary (the same fallback T3 Code applies).
            let name = match w.window_minutes {
                Some(m) => window_name(m),
                None if w.slot == "secondary" => "Weekly".into(),
                None if monthly_plan => "Monthly".into(),
                None => "5-hour".into(),
            };
            let reset = w.resets_at.is_some_and(|r| r <= now);
            let used = (!reset).then_some(w.used_percent);
            WindowLimit {
                pace: None,
                observed_at: Some(s.taken_at),
                id: match bucket {
                    Some(_) => format!("{}:{}", s.limit_id.as_deref().unwrap_or("bucket"), w.slot),
                    None => w.slot.clone(),
                },
                name: match bucket {
                    Some(b) => format!("{b} · {name}"),
                    None => name,
                },
                window_minutes: w.window_minutes,
                used_percent: used,
                left_percent: used.map(|u| (100.0 - u).clamp(0.0, 100.0)),
                resets_at: w.resets_at,
                reset_since_snapshot: reset,
                active: true,
                severity: None,
            }
        })
        .collect()
}

/// `300` → `5-hour`, `10080` → `Weekly`, `43200` → `Monthly`.
fn window_name(minutes: u64) -> String {
    const DAY: u64 = 24 * 60;
    const WEEK: u64 = 7 * DAY;
    match minutes {
        m if m >= 28 * DAY => "Monthly".into(),
        WEEK => "Weekly".into(),
        DAY => "Daily".into(),
        m if m.is_multiple_of(DAY) => format!("{}-day", m / DAY),
        m if m.is_multiple_of(60) => format!("{}-hour", m / 60),
        m => format!("{m}-minute"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use std::time::SystemTime;

    fn line(ts: &str, used: f64, resets_at: i64, plan: &str) -> String {
        format!(
            r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"limit_id":"codex","limit_name":null,"primary":{{"used_percent":{used},"window_minutes":300,"resets_at":{resets_at}}},"secondary":{{"used_percent":40.0,"window_minutes":10080,"resets_at":{resets_at}}},"credits":{{"has_credits":true,"unlimited":false,"balance":"62500.0"}},"plan_type":"{plan}","rate_limit_reached_type":null}}}}}}"#
        )
    }

    fn rollout(sessions: &Path, text: &str) {
        let day = sessions.join("2026/11/12");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-2026-11-12T10-00-00-x.jsonl"), text).unwrap();
    }

    fn at(s: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(s).unwrap().with_timezone(&Utc)
    }

    fn env_for(claude: &Path, codex: &Path) -> RootsEnv {
        RootsEnv {
            explicit: Some(format!("{}:{}", claude.display(), codex.display())),
            isolated: false,
            codex_home: None,
        }
    }

    fn account(id: &str, provider: &str, label: &str) -> ProviderAccount {
        ProviderAccount {
            id: id.into(),
            provider: provider.into(),
            label: label.into(),
            created_at: Utc::now(),
        }
    }

    #[test]
    fn fresh_codex_snapshot_reports_used_and_left_per_window() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = (dir.path().join("claude"), dir.path().join("codex"));
        std::fs::create_dir_all(&claude).unwrap();
        let reset = at("2026-11-12T15:00:00Z").timestamp();
        rollout(&codex, &line("2026-11-12T10:00:00Z", 13.0, reset, "pro"));
        let now = at("2026-11-12T10:10:00Z");
        let rows = build(
            &[],
            true,
            dir.path(),
            dir.path(),
            &env_for(&claude, &codex),
            &Default::default(),
            &Default::default(),
            now,
        );
        let row = rows.iter().find(|r| r.key == "codex:default").unwrap();
        assert_eq!(row.status, LimitStatus::Ok);
        assert_eq!(row.plan.as_deref(), Some("pro"));
        assert_eq!(row.taken_at, Some(at("2026-11-12T10:00:00Z")));
        assert_eq!(row.windows.len(), 2);
        assert_eq!(row.windows[0].name, "5-hour");
        assert_eq!(row.windows[0].used_percent, Some(13.0));
        assert_eq!(row.windows[0].left_percent, Some(87.0));
        assert_eq!(row.windows[1].name, "Weekly");
        assert_eq!(
            row.credits.as_ref().unwrap().balance.as_deref(),
            Some("62500.0")
        );
        // Claude never has numbers: unknown, with the reason.
        let claude_row = rows.iter().find(|r| r.provider == "claude").unwrap();
        assert_eq!(claude_row.status, LimitStatus::Unknown);
        assert_eq!(claude_row.reason.as_deref(), Some(CLAUDE_REASON));
        assert!(claude_row.windows.is_empty());
        assert_eq!(rows[0].provider, "codex", "codex rows first");
    }

    #[test]
    fn an_old_snapshot_is_stale_and_a_passed_reset_drops_the_percent() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = (dir.path().join("claude"), dir.path().join("codex"));
        let reset = at("2026-11-12T15:00:00Z").timestamp();
        rollout(&codex, &line("2026-11-12T10:00:00Z", 13.0, reset, "pro"));
        let now = at("2026-11-12T16:00:00Z");
        let rows = build(
            &[],
            true,
            dir.path(),
            dir.path(),
            &env_for(&claude, &codex),
            &Default::default(),
            &Default::default(),
            now,
        );
        let row = &rows[0];
        assert_eq!(row.status, LimitStatus::Stale);
        let w = &row.windows[0];
        assert!(w.reset_since_snapshot);
        assert_eq!(w.used_percent, None);
        assert_eq!(w.left_percent, None);
    }

    /// A turn the plan refused, as `codex exec` writes it (no numbers).
    fn refused(ts: &str, message: &str) -> String {
        format!(
            r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"limit_id":"premium","limit_name":null,"primary":null,"secondary":null,"credits":{{"has_credits":false,"unlimited":false,"balance":"0"}},"plan_type":null,"rate_limit_reached_type":null}}}}}}
{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"task_complete","last_agent_message":null,"error":{{"message":"{message}","codex_error_info":"usage_limit_exceeded"}}}}}}
"#
        )
    }

    const HIT: &str = "You’ve hit your usage limit. Visit https://chatgpt.com/settings/usage to purchase more credits or try again at Nov 18th, 2026 8:42 AM.";

    fn codex_default(codex: &Path, home: &Path, now: DateTime<Utc>) -> AccountLimits {
        let claude = home.join("claude");
        build(
            &[],
            true,
            home,
            home,
            &env_for(&claude, codex),
            &Default::default(),
            &Default::default(),
            now,
        )
        .into_iter()
        .find(|r| r.key == "codex:default")
        .unwrap()
    }

    #[test]
    fn a_refused_turn_reads_as_limit_reached_until_its_reset() {
        let dir = tempfile::tempdir().unwrap();
        let codex = dir.path().join("codex");
        let day = codex.join("2026/11/16");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(
            day.join("rollout-fail.jsonl"),
            refused("2026-11-16T16:44:28Z", HIT),
        )
        .unwrap();
        let reset = chrono::Local
            .with_ymd_and_hms(2026, 11, 18, 8, 42, 0)
            .unwrap()
            .with_timezone(&Utc);
        let row = codex_default(&codex, dir.path(), at("2026-11-16T16:50:00Z"));
        assert_eq!(row.status, LimitStatus::Ok, "{:?}", row.reason);
        assert_eq!(row.limit_reached.as_deref(), Some(LIMIT_HIT));
        assert_eq!(row.taken_at, Some(at("2026-11-16T16:44:28Z")));
        assert_eq!(row.windows.len(), 1);
        let w = &row.windows[0];
        assert_eq!((w.id.as_str(), w.left_percent), ("usage_limit", Some(0.0)));
        assert_eq!(w.resets_at, Some(reset));

        // No time in the sentence: unknown, but not "no limits yet".
        let other = tempfile::tempdir().unwrap();
        let codex = other.path().join("codex");
        let day = codex.join("2026/11/16");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(
            day.join("rollout-fail.jsonl"),
            refused("2026-11-16T16:44:28Z", "You’ve hit your usage limit."),
        )
        .unwrap();
        let row = codex_default(&codex, other.path(), at("2026-11-16T16:50:00Z"));
        assert_eq!(row.status, LimitStatus::Unknown);
        assert!(row.reason.unwrap().contains("hit its Codex usage limit"));
    }

    #[test]
    fn a_refused_turn_after_the_last_snapshot_marks_it_reached() {
        let dir = tempfile::tempdir().unwrap();
        let codex = dir.path().join("codex");
        // The last real numbers: nothing exhausted yet (another bucket ran out).
        let reset = at("2026-11-12T15:00:00Z").timestamp();
        rollout(&codex, &line("2026-11-12T10:00:00Z", 13.0, reset, "pro"));
        let older = SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(codex.join("2026/11/12/rollout-2026-11-12T10-00-00-x.jsonl"))
            .unwrap()
            .set_modified(older)
            .unwrap();
        let day = codex.join("2026/11/12");
        std::fs::write(
            day.join("rollout-fail.jsonl"),
            refused("2026-11-12T10:30:00Z", HIT),
        )
        .unwrap();
        let row = codex_default(&codex, dir.path(), at("2026-11-12T10:35:00Z"));
        assert_eq!(
            row.plan.as_deref(),
            Some("pro"),
            "the snapshot's numbers stay"
        );
        assert_eq!(row.limit_reached.as_deref(), Some(LIMIT_HIT));
        let ids: Vec<&str> = row.windows.iter().map(|w| w.id.as_str()).collect();
        assert_eq!(ids, ["primary", "secondary", "usage_limit"]);
    }

    #[test]
    fn profiles_are_keyed_by_account_and_explain_missing_data() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = (dir.path().join("claude"), dir.path().join("codex"));
        let sessions = dir.path().join("provider-accounts/acc1/sessions");
        rollout(
            &sessions,
            r#"{"timestamp":"2026-11-12T10:00:00Z","type":"event_msg","payload":{"type":"token_count","info":{},"rate_limits":null}}"#,
        );
        let accounts = [
            account("acc1", "codex", "Work"),
            account("acc2", "codex", "Personal"),
            account("acc3", "claude", "Max"),
            account("../evil", "codex", "Bad"),
        ];
        let now = at("2026-11-12T10:10:00Z");
        // A non-root user sees only their own profiles.
        let rows = build(
            &accounts,
            false,
            dir.path(),
            dir.path(),
            &env_for(&claude, &codex),
            &Default::default(),
            &Default::default(),
            now,
        );
        let keys: Vec<_> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "codex:account:acc1",
                "codex:account:acc2",
                "claude:account:acc3"
            ]
        );
        assert!(rows.iter().all(|r| r.status == LimitStatus::Unknown));
        assert!(rows[0].reason.as_deref().unwrap().contains("API key"));
        assert!(rows[1]
            .reason
            .as_deref()
            .unwrap()
            .contains("No Codex session"));
        assert_eq!(rows[0].account_id.as_deref(), Some("acc1"));
        assert_eq!(rows[0].label, "Work");
    }

    #[test]
    fn a_claude_session_event_turns_the_claude_row_into_numbers() {
        let dir = tempfile::tempdir().unwrap();
        let (claude, codex) = (dir.path().join("claude"), dir.path().join("codex"));
        std::fs::create_dir_all(&claude).unwrap();
        let now = Utc::now();
        // The explicit Claude root's config dir is its parent (the temp dir).
        let ev = serde_json::json!({"type":"rate_limit_event","rate_limit_info":{"status":"allowed","rateLimitType":"five_hour","utilization":0.25,"resetsAt":(now + chrono::Duration::hours(2)).timestamp()}});
        assert!(record_claude_rate_limit(Some(dir.path()), &ev, now));
        let rows = build(
            &[],
            true,
            dir.path(),
            dir.path(),
            &env_for(&claude, &codex),
            &Default::default(),
            &Default::default(),
            now,
        );
        let row = rows.iter().find(|r| r.provider == "claude").unwrap();
        assert_eq!(row.status, LimitStatus::Ok);
        assert_eq!(row.reason, None);
        assert_eq!(row.windows[0].name, "5-hour");
        assert_eq!(row.windows[0].left_percent, Some(75.0));
        let check = row.check.as_ref().unwrap();
        assert!(!check.enabled && !check.checking);
    }

    #[test]
    fn agy_and_grok_rows_come_from_the_cli_readings() {
        let dir = tempfile::tempdir().unwrap();
        let agy = dir.path().join("agy");
        std::fs::create_dir_all(&agy).unwrap();
        let (claude, codex) = (dir.path().join("claude"), dir.path().join("codex"));
        let env = RootsEnv {
            explicit: Some(format!(
                "{}:{}:{}",
                claude.display(),
                codex.display(),
                agy.display()
            )),
            isolated: false,
            codex_home: None,
        };
        let now = at("2026-11-13T13:05:00Z");
        let build_with = |readings: &probes::Readings| {
            build(
                &[],
                true,
                dir.path(),
                dir.path(),
                &env,
                &Default::default(),
                readings,
                now,
            )
        };
        // agy has not answered yet: a row with the reason; no grok provider: no row.
        let rows = build_with(&Default::default());
        let keys: Vec<_> = rows.iter().map(|r| r.key.as_str()).collect();
        assert!(keys.contains(&"agy:default"), "{keys:?}");
        assert!(!keys.contains(&"grok:default"));
        let reading = |answer| probes::Reading {
            taken_at: at("2026-11-13T13:00:00Z"),
            answer,
        };
        let agy_data = serde_json::json!({"groups":[{"name":"Gemini Models","buckets":[{"id":"gemini-5h","window":"5h","remaining_fraction":0.66,"reset_time":"2026-11-13T15:24:17Z"}]}]});
        let readings = probes::Readings::from([
            ("agy", reading(Ok(agy_data))),
            ("grok", reading(Err("grok exited before answering.".into()))),
        ]);
        let rows = build_with(&readings);
        let agy_row = rows.iter().find(|r| r.key == "agy:default").unwrap();
        assert_eq!(agy_row.status, LimitStatus::Ok);
        assert_eq!(agy_row.windows[0].left_percent, Some(66.0));
        let grok = rows.last().unwrap();
        assert_eq!(
            (grok.key.as_str(), grok.status),
            ("grok:default", LimitStatus::Unknown)
        );
    }

    #[test]
    fn window_names_follow_their_length() {
        assert_eq!(window_name(300), "5-hour");
        assert_eq!(window_name(10080), "Weekly");
        assert_eq!(window_name(43200), "Monthly");
        assert_eq!(window_name(1440), "Daily");
        assert_eq!(window_name(2880), "2-day");
        assert_eq!(window_name(45), "45-minute");
    }

    #[test]
    fn serialized_shape_matches_the_contract() {
        let row = unknown_row(
            "claude:~/.claude".into(),
            "claude",
            None,
            "Default Claude login".into(),
            "default",
            CLAUDE_REASON,
        );
        let v = serde_json::to_value(&row).unwrap();
        assert_eq!(v["status"], "unknown");
        for key in [
            "key",
            "provider",
            "account_id",
            "label",
            "source",
            "status",
            "reason",
            "plan",
            "taken_at",
            "windows",
            "credits",
            "limit_reached",
            "check",
        ] {
            assert!(v.get(key).is_some(), "{key}");
        }
    }

    #[test]
    fn inactive_claude_sub_and_hidden_grok_are_excluded_from_remaining_limits() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".claude/projects")).unwrap();
        std::fs::create_dir_all(home.join(".claude-work/projects")).unwrap();
        std::fs::create_dir_all(home.join(".claude-sub/projects")).unwrap();
        std::fs::create_dir_all(home.join(".codex/sessions")).unwrap();
        std::fs::create_dir_all(home.join(".gemini/antigravity-cli/brain")).unwrap();
        let env = RootsEnv {
            explicit: None,
            isolated: false,
            codex_home: None,
        };
        let now = at("2026-11-15T20:00:00Z");
        let readings = probes::Readings::from([(
            "grok",
            probes::Reading {
                taken_at: now,
                answer: Err("cached before hiding".into()),
            },
        )]);
        let args = vec!["--dangerously-skip-permissions".to_string()];
        let active = ActiveLimitProviders::from_specs_with_env_in(
            [
                ("codex", "codex", &[][..], Some("codex"), None),
                ("claude", "claude", args.as_slice(), Some("claude"), None),
                (
                    "claudework",
                    "claude-work",
                    args.as_slice(),
                    Some("claude"),
                    None,
                ),
                ("agy", "agy", &[][..], Some("agy"), None),
            ],
            &home,
        );
        let rows = build_filtered(
            &[],
            true,
            dir.path(),
            &home,
            &env,
            &Default::default(),
            &readings,
            &Default::default(),
            now,
            Some(&active),
        );
        let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "codex:default",
                "claude:~/.claude",
                "claude:~/.claude-work",
                "agy:default",
            ]
        );
    }

    #[test]
    fn custom_only_claudework_hides_default_claude_uninstalled_agy_and_merges_summary_rows() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        std::fs::create_dir_all(home.join(".claude/projects")).unwrap();
        // Freshly logged-in `~/.claude-work` with `.credentials.json` before its first session.
        std::fs::create_dir_all(home.join(".claude-work")).unwrap();
        std::fs::write(home.join(".claude-work/.credentials.json"), "{}").unwrap();
        std::fs::create_dir_all(home.join(".claude-sub/projects")).unwrap();
        std::fs::create_dir_all(home.join(".codex/sessions")).unwrap();
        std::fs::create_dir_all(home.join(".gemini/antigravity-cli/brain")).unwrap();

        let active = ActiveLimitProviders::from_specs_with_env_in(
            [
                ("codex", "codex", &[][..], Some("codex"), None),
                ("claudework", "claude-work", &[][..], Some("claude"), None),
                ("agy", "agy", &[][..], Some("agy"), None),
            ],
            &home,
        )
        .with_installed_families(["codex", "claude"]);

        assert!(!active.is_builtin_slug_enabled("claude"));
        assert!(active.is_family_enabled("claude"));
        assert!(active.is_enabled("claude"));
        assert!(active.is_enabled("agy"));
        assert!(!active.is_installed("agy"));

        let env = RootsEnv {
            explicit: None,
            isolated: false,
            codex_home: None,
        };
        let rows = build_filtered(
            &[],
            true,
            dir.path(),
            &home,
            &env,
            &Default::default(),
            &Default::default(),
            &Default::default(),
            at("2026-11-15T20:00:00Z"),
            Some(&active),
        );
        let keys: Vec<&str> = rows.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(
            keys,
            ["codex:default", "claude:~/.claude-work"],
            "disabled default ~/.claude, orphan ~/.claude-sub, and uninstalled agy must stay hidden"
        );

        let mut summary = crate::UsageSummary {
            days: 7,
            total_events: 10,
            total_input_tokens: 1_000,
            total_output_tokens: 500,
            total_tokens: 1_500,
            total_cost_usd: 1.50,
            providers: vec![
                crate::ProviderUsage {
                    provider: "claudework".into(),
                    events: 3,
                    input_tokens: 300,
                    output_tokens: 150,
                    total_tokens: 450,
                    cost_usd: 0.45,
                    ..Default::default()
                },
                crate::ProviderUsage {
                    provider: "claude-work".into(),
                    events: 4,
                    input_tokens: 400,
                    output_tokens: 200,
                    total_tokens: 600,
                    cost_usd: 0.60,
                    ..Default::default()
                },
                crate::ProviderUsage {
                    provider: "claude-sub".into(),
                    events: 2,
                    input_tokens: 200,
                    output_tokens: 100,
                    total_tokens: 300,
                    cost_usd: 0.30,
                    ..Default::default()
                },
                crate::ProviderUsage {
                    provider: "grok".into(),
                    events: 1,
                    input_tokens: 100,
                    output_tokens: 50,
                    total_tokens: 150,
                    cost_usd: 0.15,
                    ..Default::default()
                },
            ],
            models: vec![
                crate::ModelUsage {
                    provider: "claudework".into(),
                    model: "claude-sonnet-4-5".into(),
                    events: 3,
                    total_tokens: 450,
                    cost_usd: 0.45,
                    ..Default::default()
                },
                crate::ModelUsage {
                    provider: "claude:~/.claude-work".into(),
                    model: "claude-sonnet-4-5".into(),
                    events: 4,
                    total_tokens: 600,
                    cost_usd: 0.60,
                    ..Default::default()
                },
                crate::ModelUsage {
                    provider: "claude-sub".into(),
                    model: "claude-sonnet-4-5".into(),
                    events: 2,
                    total_tokens: 300,
                    cost_usd: 0.30,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        // Merged onto the custom slug; the orphan dir and the disabled grok
        // stay (All ⊇ Otto) and the totals are untouched.
        active.canonicalize_summary_in(&mut summary, &home);
        let p: Vec<_> = summary
            .providers
            .iter()
            .map(|p| (p.provider.as_str(), p.events, p.total_tokens))
            .collect();
        assert_eq!(
            p,
            [
                ("claudework", 7, 1_050),
                ("claude-sub", 2, 300),
                ("grok", 1, 150)
            ]
        );
        assert_eq!((summary.total_events, summary.total_tokens), (10, 1_500));
        let m: Vec<_> = summary
            .models
            .iter()
            .map(|m| (m.provider.as_str(), m.total_tokens))
            .collect();
        assert_eq!(m, [("claudework", 1_050), ("claude-sub", 300)]);
    }

    #[test]
    fn canonicalize_rounds_merged_costs_like_the_rollups() {
        let active = ActiveLimitProviders::from_specs_with_env_in(
            [("claudework", "claude-work", &[][..], Some("claude"), None)],
            Path::new("/home/x"),
        );
        let mut summary = crate::UsageSummary::default();
        for (provider, cost) in [("claudework", 0.1), ("claude-work", 0.2)] {
            summary.providers.push(crate::ProviderUsage {
                provider: provider.into(),
                cost_usd: cost,
                ..Default::default()
            });
        }
        active.canonicalize_summary_in(&mut summary, Path::new("/home/x"));
        assert_eq!(
            summary.providers[0].cost_usd, 0.3,
            "not 0.30000000000000004"
        );
    }

    #[test]
    fn canonicalize_merges_a_long_window_by_key() {
        // 180 days x many distinct models (agy can record one per request):
        // every row is visited once and same-key rows meet in one.
        let active = ActiveLimitProviders::from_specs_with_env_in(
            [("claudework", "claude-work", &[][..], Some("claude"), None)],
            Path::new("/home/x"),
        );
        let mut summary = crate::UsageSummary::default();
        for day in 0..180 {
            for model in 0..100 {
                for provider in ["claudework", "claude-work"] {
                    summary.daily_models.push(crate::DailyModelUsage {
                        day: format!("d{day}"),
                        provider: provider.into(),
                        model: format!("m{model}"),
                        total_tokens: 1,
                        ..Default::default()
                    });
                }
            }
        }
        active.canonicalize_summary_in(&mut summary, Path::new("/home/x"));
        assert_eq!(summary.daily_models.len(), 18_000);
        assert!(summary
            .daily_models
            .iter()
            .all(|d| d.provider == "claudework" && d.total_tokens == 2));
    }

    #[test]
    fn reset_for_reads_the_logins_exhausted_window() {
        let at = |h: i64| Utc::now() + chrono::TimeDelta::hours(h);
        let window = |id: &str, left: f64, resets: DateTime<Utc>| WindowLimit {
            pace: None,
            observed_at: None,
            id: id.into(),
            name: id.into(),
            window_minutes: None,
            used_percent: Some(100.0 - left),
            left_percent: Some(left),
            resets_at: Some(resets),
            reset_since_snapshot: false,
            active: true,
            severity: None,
        };
        let row = |key: &str, windows: Vec<WindowLimit>| AccountLimits {
            key: key.into(),
            provider: "codex".into(),
            account_id: None,
            label: key.into(),
            source: "default".into(),
            status: LimitStatus::Ok,
            reason: None,
            plan: None,
            taken_at: None,
            windows,
            credits: None,
            limit_reached: None,
            check: None,
        };
        let resp = LimitsResp {
            accounts: vec![
                row(
                    "codex:default",
                    vec![
                        window("primary", 0.0, at(2)),
                        window("secondary", 40.0, at(90)),
                    ],
                ),
                row(
                    "codex:account:a1",
                    vec![
                        window("primary", 0.0, at(1)),
                        window("secondary", 0.0, at(30)),
                    ],
                ),
            ],
            generated_at: Utc::now(),
            stale_after_secs: 600,
            save_pending: false,
        };
        let r = |a| reset_for(&resp, "codex", a, None).map(|t| (t - Utc::now()).num_hours());
        assert_eq!(r(None), Some(1), "the default login's exhausted window");
        assert_eq!(
            r(Some("a1")),
            Some(29),
            "the account's latest exhausted window"
        );
        assert_eq!(reset_for(&resp, "claude", None, None), None);
        assert_eq!(
            r(Some("missing")),
            None,
            "never borrow the default login's reset"
        );
    }

    #[test]
    fn live_codex_reading_prevents_idle_stale_and_includes_extras() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let codex_home = home.join(".codex");
        let sessions = codex_home.join("sessions");
        let old_reset = at("2026-11-12T15:00:00Z").timestamp();
        // Rollout is 2 hours old (> STALE_AFTER_SECS).
        rollout(
            &sessions,
            &line("2026-11-12T10:00:00Z", 55.0, old_reset, "plus"),
        );
        let env = RootsEnv {
            explicit: None,
            isolated: false,
            codex_home: None,
        };
        let now = at("2026-11-12T12:00:00Z");
        let live_taken = at("2026-11-12T11:58:00Z");
        let live_json = serde_json::json!({
            "rateLimits": {
                "limitId": "codex",
                "primary": {
                    "usedPercent": 8.0,
                    "windowDurationMins": 10080,
                    "resetsAt": at("2026-11-19T12:00:00Z").timestamp()
                },
                "secondary": {
                    "usedPercent": 15.0,
                    "windowDurationMins": 300,
                    "resetsAt": at("2026-11-12T17:00:00Z").timestamp()
                },
                "credits": {
                    "hasCredits": true,
                    "unlimited": false,
                    "balance": "120.5"
                },
                "planType": "pro",
                "rateLimitReachedType": null
            },
            "rateLimitsByLimitId": {
                "codex": {
                    "limitId": "codex",
                    "primary": { "usedPercent": 8.0, "windowDurationMins": 10080 }
                },
                "codex_spark": {
                    "limitName": "Codex Spark",
                    "primary": {
                        "usedPercent": 20.0,
                        "windowDurationMins": 300,
                        "resetsAt": at("2026-11-12T17:00:00Z").timestamp()
                    }
                }
            }
        });
        let parsed = codex::parse_rate_limits(&live_json, live_taken);
        let codex_readings = codex::CodexReadings::from([(
            codex_home.clone(),
            codex::CodexReading {
                taken_at: live_taken,
                epoch: 0,
                answer: Ok(parsed),
            },
        )]);

        let rows = build_filtered(
            &[],
            true,
            dir.path(),
            &home,
            &env,
            &Default::default(),
            &Default::default(),
            &codex_readings,
            now,
            None,
        );
        let row = rows.iter().find(|r| r.key == "codex:default").unwrap();
        assert_eq!(
            row.status,
            LimitStatus::Ok,
            "fresh live reading must not be stale"
        );
        assert_eq!(row.plan.as_deref(), Some("pro"));
        assert_eq!(row.taken_at, Some(live_taken));
        assert_eq!(row.windows.len(), 3);
        assert_eq!(row.windows[0].name, "Weekly");
        assert_eq!(row.windows[0].used_percent, Some(8.0));
        assert_eq!(row.windows[0].left_percent, Some(92.0));
        assert_eq!(row.windows[1].name, "5-hour");
        assert_eq!(row.windows[1].used_percent, Some(15.0));
        assert_eq!(row.windows[2].name, "Codex Spark · 5-hour");
        assert_eq!(row.windows[2].used_percent, Some(20.0));
        assert_eq!(
            row.credits.as_ref().unwrap().balance.as_deref(),
            Some("120.5")
        );
    }

    #[test]
    fn codex_probe_failure_falls_back_to_rollout_scan_and_newer_rollout_wins() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let codex_home = home.join(".codex");
        let sessions = codex_home.join("sessions");
        let reset = at("2026-11-12T15:00:00Z").timestamp();
        rollout(&sessions, &line("2026-11-12T10:00:00Z", 33.0, reset, "pro"));
        let env = RootsEnv {
            explicit: None,
            isolated: false,
            codex_home: None,
        };
        let now = at("2026-11-12T10:10:00Z");

        // 1. Live probe errored (signed out / offline / binary missing): rollout scan answers.
        let failed = codex::CodexReadings::from([(
            codex_home.clone(),
            codex::CodexReading {
                taken_at: now,
                epoch: 0,
                answer: Err(
                    "codex refused account/rateLimits/read: authentication required".into(),
                ),
            },
        )]);
        let rows = build_filtered(
            &[],
            true,
            dir.path(),
            &home,
            &env,
            &Default::default(),
            &Default::default(),
            &failed,
            now,
            None,
        );
        let row = rows.iter().find(|r| r.key == "codex:default").unwrap();
        assert_eq!(row.status, LimitStatus::Ok);
        assert_eq!(row.windows[0].used_percent, Some(33.0));
        assert_eq!(row.taken_at, Some(at("2026-11-12T10:00:00Z")));

        // 2. Live reading older than a newer rollout turn: newer rollout snapshot wins.
        let older_live_at = at("2026-11-12T09:57:00Z");
        let older_parsed = codex::parse_rate_limits(
            &serde_json::json!({
                "rateLimits": {
                    "limitId": "codex",
                    "primary": { "usedPercent": 10.0, "windowDurationMins": 300, "resetsAt": reset },
                    "planType": "pro"
                }
            }),
            older_live_at,
        );
        let older_live = codex::CodexReadings::from([(
            codex_home,
            codex::CodexReading {
                taken_at: older_live_at,
                epoch: 0,
                answer: Ok(older_parsed),
            },
        )]);
        let rows = build_filtered(
            &[],
            true,
            dir.path(),
            &home,
            &env,
            &Default::default(),
            &Default::default(),
            &older_live,
            now,
            None,
        );
        let row = rows.iter().find(|r| r.key == "codex:default").unwrap();
        assert_eq!(row.windows[0].used_percent, Some(33.0));
        assert_eq!(row.taken_at, Some(at("2026-11-12T10:00:00Z")));
    }

    #[test]
    fn live_codex_reading_works_before_first_rollout_for_default_and_account() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let default_codex_home = home.join(".codex");
        let acc_home = dir.path().join("provider-accounts/acc1");
        std::fs::create_dir_all(&default_codex_home).unwrap();
        std::fs::create_dir_all(&acc_home).unwrap();
        // Neither has a `sessions/` directory or any rollout file yet.
        let env = RootsEnv {
            explicit: None,
            isolated: false,
            codex_home: None,
        };
        let now = at("2026-11-12T12:00:00Z");
        let reset = at("2026-11-19T12:00:00Z").timestamp();
        let make = |pct: f64, reached: Option<&str>| {
            let parsed = codex::parse_rate_limits(
                &serde_json::json!({
                    "rateLimits": {
                        "limitId": "codex",
                        "primary": { "usedPercent": pct, "windowDurationMins": 10080, "resetsAt": reset },
                        "planType": "pro",
                        "rateLimitReachedType": reached
                    }
                }),
                now,
            );
            codex::CodexReading {
                taken_at: now,
                epoch: 0,
                answer: Ok(parsed),
            }
        };
        let codex_readings = codex::CodexReadings::from([
            (default_codex_home, make(5.0, None)),
            (acc_home, make(100.0, Some("primary"))),
        ]);
        let accounts = [account("acc1", "codex", "Work Codex")];
        let rows = build_filtered(
            &accounts,
            true,
            dir.path(),
            &home,
            &env,
            &Default::default(),
            &Default::default(),
            &codex_readings,
            now,
            None,
        );
        let default_row = rows.iter().find(|r| r.key == "codex:default").unwrap();
        assert_eq!(default_row.status, LimitStatus::Ok);
        assert_eq!(default_row.windows[0].used_percent, Some(5.0));
        let acc_row = rows.iter().find(|r| r.key == "codex:account:acc1").unwrap();
        assert_eq!(acc_row.status, LimitStatus::Ok);
        assert_eq!(acc_row.windows[0].used_percent, Some(100.0));
        assert_eq!(acc_row.limit_reached.as_deref(), Some("primary"));
    }

    /// A named login's last turn in Otto, in the current CLI's rollout shape
    /// (weekly-only `primary`, `secondary: null`, `individual_limit` and
    /// `spend_control_reached`, credits with a decimal-string balance).
    fn weekly_line(ts: &str, used: f64, resets_at: i64, balance: &str) -> String {
        format!(
            r#"{{"timestamp":"{ts}","type":"event_msg","payload":{{"type":"token_count","info":null,"rate_limits":{{"limit_id":"codex","limit_name":null,"primary":{{"used_percent":{used},"window_minutes":10080,"resets_at":{resets_at}}},"secondary":null,"credits":{{"has_credits":true,"unlimited":false,"balance":"{balance}"}},"individual_limit":null,"spend_control_reached":null,"plan_type":"pro","rate_limit_reached_type":null}}}}}}"#
        )
    }

    /// The owner's case: the default login is fresh, the named `work` login
    /// ran its last turn in Otto two days ago and is used up now (spending
    /// credits) from elsewhere. While its live check fails the row is Stale and
    /// says why the numbers are old; once Codex answers for it, the row is the
    /// live state: weekly used up, credits with the balance as reported now.
    #[test]
    fn a_named_codex_login_is_live_when_codex_answers_and_says_why_when_not() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let default_home = home.join(".codex");
        let acc_home = dir.path().join("provider-accounts/acc1");
        let reset = at("2026-11-16T09:00:00Z").timestamp();
        rollout(
            &default_home.join("sessions"),
            &weekly_line("2026-11-12T11:55:00Z", 100.0, reset, "0"),
        );
        rollout(
            &acc_home.join("sessions"),
            &weekly_line("2026-11-10T12:00:00Z", 89.0, reset, "62500.0000000000"),
        );
        let env = RootsEnv {
            explicit: None,
            isolated: false,
            codex_home: None,
        };
        let now = at("2026-11-12T12:00:00Z");
        let accounts = [account("acc1", "codex", "work")];
        let rows_with = |readings: &codex::CodexReadings| {
            build_filtered(
                &accounts,
                true,
                dir.path(),
                &home,
                &env,
                &Default::default(),
                &Default::default(),
                readings,
                now,
                None,
            )
        };

        let failed = codex::CodexReadings::from([(
            acc_home.clone(),
            codex::CodexReading {
                taken_at: now,
                epoch: 0,
                answer: Err("codex refused account/rateLimits/read: codex account authentication required to read rate limits".into()),
            },
        )]);
        let rows = rows_with(&failed);
        let default_row = rows.iter().find(|r| r.key == "codex:default").unwrap();
        assert_eq!(default_row.status, LimitStatus::Ok);
        assert_eq!(default_row.reason, None);
        let work = rows.iter().find(|r| r.key == "codex:account:acc1").unwrap();
        assert_eq!(work.status, LimitStatus::Stale);
        assert_eq!(work.taken_at, Some(at("2026-11-10T12:00:00Z")));
        let reason = work.reason.as_deref().expect("a stale row says why");
        assert!(reason.contains("authentication required"), "{reason}");
        assert!(reason.contains("last turn Otto saw"), "{reason}");

        // No live reading at all (Codex not installed, first probe in flight).
        let rows = rows_with(&Default::default());
        let work = rows.iter().find(|r| r.key == "codex:account:acc1").unwrap();
        assert_eq!(work.status, LimitStatus::Stale);
        assert!(work
            .reason
            .as_deref()
            .unwrap()
            .contains("not reported live limits"));

        let live = codex::parse_rate_limits(
            &serde_json::json!({
                "rateLimits": {
                    "limitId": "codex",
                    "limitName": null,
                    "primary": { "usedPercent": 100, "windowDurationMins": 10080, "resetsAt": reset },
                    "secondary": null,
                    "credits": { "hasCredits": true, "unlimited": false, "balance": "62166.9884250000" },
                    "individualLimit": null,
                    "spendControlReached": null,
                    "planType": "pro",
                    "rateLimitReachedType": null
                }
            }),
            now,
        );
        let answered = codex::CodexReadings::from([(
            acc_home,
            codex::CodexReading {
                taken_at: now,
                epoch: 0,
                answer: Ok(live),
            },
        )]);
        let rows = rows_with(&answered);
        let work = rows.iter().find(|r| r.key == "codex:account:acc1").unwrap();
        assert_eq!(work.status, LimitStatus::Ok);
        assert_eq!(work.reason, None);
        assert_eq!(work.taken_at, Some(now));
        assert_eq!(work.windows.len(), 1);
        assert_eq!(work.windows[0].name, "Weekly");
        assert_eq!(work.windows[0].left_percent, Some(0.0));
        let credits = work.credits.as_ref().unwrap();
        assert!(credits.has_credits);
        assert_eq!(credits.balance.as_deref(), Some("62166.9884250000"));
    }
}
