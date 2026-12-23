//! Best-effort USD cost estimation from token counts.
//!
//! Used only when a recorder didn't supply an explicit `cost_usd`. Rates are
//! per 1M tokens and track published list prices as of [`PRICED_AS_OF`]; the
//! result is an estimate, surfaced as such in the UI.
//!
//! Four token classes are priced independently:
//!   * **input** — uncached prompt tokens, at the model's base input rate.
//!   * **output** — generated tokens, at the model's output rate.
//!   * **cache read** — tokens served from the prompt cache, at ~0.1× input
//!     (model-specific on the newest models: Opus 5.5 / 5.6 $0.20 = 0.05×,
//!     Fable 5.1 / 5.2 $0.25 / $0.20 = 0.025×).
//!   * **cache write** — tokens written to the prompt cache: 1.25× input for
//!     the 5-minute TTL, 2× for the 1-hour TTL. Claude Code reports the split
//!     (`usage.cache_creation.ephemeral_1h_input_tokens`) and now writes most of
//!     its cache at 1 h; see [`estimate_cost_with_1h`]. Without a split every
//!     write is priced at the 5-minute rate.
//!
//! The four classes are DISJOINT: `input` is what neither came from the cache
//! nor went into it. A provider total that includes the cached tokens (an agent
//! turn's `TurnTokenUsage::input_tokens`) goes through [`estimate_turn_cost`],
//! which splits it, or those tokens are charged twice.
//!
//! Unknown models fall back to a conservative non-zero tier (see
//! [`FALLBACK`]) rather than silently costing $0 — a brand-new model id must
//! never under-report spend. Such turns are tagged via [`is_priced`] so callers
//! can flag estimates made against the fallback.

/// Date the rate table below was last reconciled against published list prices.
/// Bump this whenever a rate changes. The Claude rates are the table at
/// <https://platform.claude.com/docs/en/about-claude/pricing> (read on this
/// date): base input, cache read and output per model; 5-minute and 1-hour
/// cache writes are 1.25× and 2× the base input on every row. Not modelled: fast
/// mode, US-only inference (1.1×) and batch prices, which no transcript names.
pub const PRICED_AS_OF: &str = "2026-12-22";

/// Cache-read tokens cost ~0.1× the base input rate.
const CACHE_READ_FACTOR: f64 = 0.1;
/// Cache-write (5m TTL) tokens cost ~1.25× the base input rate.
const CACHE_WRITE_FACTOR: f64 = 1.25;
/// Cache-write (1h TTL) tokens cost 2× the base input rate.
const CACHE_WRITE_1H_FACTOR: f64 = 2.0;

/// Per-model rates, all per 1M tokens.
#[derive(Clone, Copy)]
struct Rates {
    /// Base input $/1M.
    input: f64,
    /// Output $/1M.
    output: f64,
    /// Cache-read $/1M when it isn't the usual 0.1× input.
    cache_read: Option<f64>,
    /// A second card for long prompts: `(threshold, input, output)` applies
    /// when a turn's prompt (input + cache read + cache write) exceeds
    /// `threshold` tokens. Cache rates follow the chosen input rate.
    long_prompt: Option<(u64, f64, f64)>,
}

impl Rates {
    const fn new(input: f64, output: f64) -> Self {
        Self {
            input,
            output,
            cache_read: None,
            long_prompt: None,
        }
    }

    /// A rate card that switches to `(long_input, long_output)` for prompts
    /// over `threshold` tokens.
    const fn with_long_prompt(
        input: f64,
        output: f64,
        threshold: u64,
        long_input: f64,
        long_output: f64,
    ) -> Self {
        Self {
            input,
            output,
            cache_read: None,
            long_prompt: Some((threshold, long_input, long_output)),
        }
    }

    /// The card for a turn whose prompt is `prompt_tokens` long.
    fn for_prompt(self, prompt_tokens: u64) -> Self {
        match self.long_prompt {
            Some((threshold, input, output)) if prompt_tokens > threshold => {
                Self::new(input, output)
            }
            _ => self,
        }
    }

    /// A rate card with an explicit (non-0.1×) cache-read price.
    const fn with_cache_read(input: f64, output: f64, cache_read: f64) -> Self {
        Self {
            input,
            output,
            cache_read: Some(cache_read),
            long_prompt: None,
        }
    }

    /// Cache-read $/1M (explicit, else derived from the base input rate).
    fn cache_read(&self) -> f64 {
        self.cache_read.unwrap_or(self.input * CACHE_READ_FACTOR)
    }

    /// Cache-write $/1M (derived from the base input rate).
    fn cache_write(&self) -> f64 {
        self.input * CACHE_WRITE_FACTOR
    }
}

/// Conservative non-zero fallback for unrecognized / brand-new models. Priced
/// at the Opus tier so a new flagship model is over-estimated rather than
/// billed at $0. Turns priced with this should be flagged via [`is_priced`].
const FALLBACK: Rates = Rates::new(5.0, 25.0);

/// Resolve a model id to its rate card. Matching is case-insensitive and
/// substring-based but ordered most-specific-first so a known model is never
/// missed (e.g. "fable" / "mythos" before the generic Opus tier, "mini" before
/// the generic gpt tier). Returns `None` for unknown models so the caller can
/// apply the non-zero [`FALLBACK`] and flag the estimate.
fn lookup(model: &str) -> Option<Rates> {
    let mut stack_buf = [0u8; 128];
    let heap_buf: String;
    let m: &str = if model.len() <= stack_buf.len() && model.is_ascii() {
        for (dst, &src) in stack_buf.iter_mut().zip(model.as_bytes()) {
            *dst = src.to_ascii_lowercase();
        }
        // SAFETY: `model.is_ascii()` guarantees every byte is valid ASCII/UTF-8.
        std::str::from_utf8(&stack_buf[..model.len()]).unwrap_or(model)
    } else {
        heap_buf = model.to_lowercase();
        &heap_buf
    };

    // ── Anthropic ──────────────────────────────────────────────────────────
    // Fable / Mythos — flagship tier. Match before "opus"/"sonnet" so the
    // family name wins even if a vendored id strings them together.
    let alias = is_alias(m);
    if m.contains("fable") || m.contains("mythos") {
        if alias || m.contains("fable-5-2") || m.contains("mythos-5-2") {
            return Some(Rates::with_cache_read(8.0, 40.0, 0.20));
        }
        if m.contains("fable-5-1") || m.contains("mythos-5-1") {
            return Some(Rates::with_cache_read(10.0, 50.0, 0.25));
        }
        return Some(Rates::new(10.0, 50.0));
    }
    if m.contains("haiku") {
        // Claude 3.x Haiku ids: `claude-3-5-haiku-*`, `claude-3-haiku-*`.
        if m.contains("3-5-haiku") || m.contains("haiku-3-5") {
            return Some(Rates::new(0.8, 4.0));
        }
        if m.contains("3-haiku") || m.contains("haiku-3") {
            return Some(Rates::new(0.25, 1.25));
        }
        // Haiku 5.5: two cards chosen by prompt length.
        if alias || m.contains("haiku-5-5") {
            return Some(Rates::with_long_prompt(0.10, 0.50, 100_000, 0.50, 2.50));
        }
        return Some(Rates::new(1.0, 5.0));
    }
    if m.contains("opus") {
        if alias || m.contains("opus-5-6") || m.contains("opus-5-5") {
            return Some(Rates::with_cache_read(4.0, 20.0, 0.20));
        }
        // Opus 4 / 4.1 and Claude 3 Opus kept the old $15/$75 card.
        if is_legacy_opus(m) {
            return Some(Rates::new(15.0, 75.0));
        }
        return Some(Rates::new(5.0, 25.0));
    }
    if m.contains("sonnet") {
        if alias || m.contains("sonnet-5-6") || m.contains("sonnet-5-5") {
            return Some(Rates::with_cache_read(2.0, 10.0, 0.10));
        }
        if m.contains("sonnet-5") {
            return Some(Rates::new(2.0, 10.0));
        }
        return Some(Rates::new(3.0, 15.0));
    }

    // ── OpenAI / Codex ─────────────────────────────────────────────────────
    // "-mini" tiers must be checked before the generic gpt/o-series tier.
    if m.contains("gpt-4o-mini") || m.contains("o4-mini") || m.contains("-mini") {
        return Some(Rates::new(0.15, 0.60));
    }
    if m.contains("gpt") || m.contains("codex") || m.contains("o3") || m.contains("o1") {
        return Some(Rates::new(2.5, 10.0));
    }

    None
}

/// A family name with no version (`opus`, `sonnet[1m]`, `claude-haiku`): what a
/// person picks. Claude Code runs the family's newest model for it, so it is
/// priced as that one; the id a transcript names is always the better key.
fn is_alias(m: &str) -> bool {
    !m.trim_end_matches("[1m]")
        .contains(|c: char| c.is_ascii_digit())
}

/// `claude-opus-4-20250514`, `claude-opus-4-1[-date]`, `claude-opus-4-0`,
/// `claude-3-opus-*` — the generation before the 4.5 price cut. Opus 4.5–4.8
/// (`claude-opus-4-5` … `-4-8`) are NOT legacy.
fn is_legacy_opus(m: &str) -> bool {
    if m.contains("3-opus") || m.contains("opus-3") {
        return true;
    }
    let Some(pos) = m.find("opus-4") else {
        return false;
    };
    let rest = &m[pos + "opus-4".len()..];
    let Some(rest) = rest.strip_prefix('-') else {
        return rest.is_empty() || !rest.starts_with(|c: char| c.is_ascii_digit());
    };
    let minor: String = rest.chars().take_while(char::is_ascii_digit).collect();
    // A date suffix (`-20250514`) right after `opus-4` means plain Opus 4.
    minor.is_empty() || minor.len() >= 8 || minor == "0" || minor == "1"
}

/// Whether `model` resolves to a known rate card. When `false`, [`estimate_cost`]
/// still returns a non-zero estimate (via [`FALLBACK`]) but the caller should
/// treat the figure as a flagged guess for a new/unknown model.
pub fn is_priced(model: &str) -> bool {
    lookup(model).is_some()
}

/// Estimate USD cost for a turn given the model id and token counts, pricing
/// input, output, cache-read, and cache-write tokens at the per-model rates.
/// Unknown models use the conservative non-zero [`FALLBACK`] rather than $0.
pub fn estimate_cost(
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
) -> f64 {
    estimate_cost_with_1h(
        model,
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        0,
    )
}

/// [`estimate_cost`] where `cache_write_1h_tokens` of the `cache_write_tokens`
/// were written with the 1-hour TTL (2× input); the rest are 5-minute writes.
pub fn estimate_cost_with_1h(
    model: &str,
    input_tokens: u64,
    output_tokens: u64,
    cache_read_tokens: u64,
    cache_write_tokens: u64,
    cache_write_1h_tokens: u64,
) -> f64 {
    let prompt_tokens = input_tokens
        .saturating_add(cache_read_tokens)
        .saturating_add(cache_write_tokens);
    let r = lookup(model).unwrap_or(FALLBACK).for_prompt(prompt_tokens);
    let per_m = |tokens: u64, rate: f64| {
        let v = (tokens as f64 / 1_000_000.0) * rate;
        if v.is_finite() {
            v
        } else {
            0.0
        }
    };
    let write_1h = cache_write_1h_tokens.min(cache_write_tokens);
    let total = per_m(input_tokens, r.input)
        + per_m(output_tokens, r.output)
        + per_m(cache_read_tokens, r.cache_read())
        + per_m(cache_write_tokens - write_1h, r.cache_write())
        + per_m(write_1h, r.input * CACHE_WRITE_1H_FACTOR);
    if total.is_finite() {
        total
    } else {
        0.0
    }
}

/// Estimate a whole agent turn, whose input total INCLUDES what it read from and
/// wrote to the cache (`TurnTokenUsage`'s meaning of input): each token is
/// charged once, at its own rate. A cache figure above the total is clamped.
pub fn estimate_turn_cost(model: &str, turn: &otto_core::agent_runtime::TurnTokenUsage) -> f64 {
    let (fresh, read, write) = split_input(turn);
    estimate_cost_with_1h(
        model,
        fresh,
        turn.output_tokens,
        read,
        write,
        turn.cache_write_1h_tokens.unwrap_or(0),
    )
}

/// A turn's input as disjoint `(fresh, cache read, cache write)` counts.
pub fn split_input(turn: &otto_core::agent_runtime::TurnTokenUsage) -> (u64, u64, u64) {
    let read = turn.cached_input_tokens.unwrap_or(0).min(turn.input_tokens);
    let rest = turn.input_tokens - read;
    let write = turn.cache_write_tokens.unwrap_or(0).min(rest);
    (rest - write, read, write)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 1M tokens of each class makes the per-class rates easy to read off.
    fn cost(model: &str) -> f64 {
        estimate_cost(model, 1_000_000, 1_000_000, 1_000_000, 1_000_000)
    }

    /// 1-hour cache writes cost 2× input, 5-minute ones 1.25×; no split (or a
    /// split larger than the writes) prices like before.
    #[test]
    fn one_hour_cache_writes_cost_twice_input() {
        let m = "claude-opus-4-8"; // $5 input
        let five_m = estimate_cost(m, 0, 0, 0, 1_000_000);
        assert!((five_m - 6.25).abs() < 1e-9, "got {five_m}");
        let one_h = estimate_cost_with_1h(m, 0, 0, 0, 1_000_000, 1_000_000);
        assert!((one_h - 10.0).abs() < 1e-9, "got {one_h}");
        let mixed = estimate_cost_with_1h(m, 0, 0, 0, 1_000_000, 400_000);
        assert!(
            (mixed - (0.6 * 6.25 + 0.4 * 10.0)).abs() < 1e-9,
            "got {mixed}"
        );
        let capped = estimate_cost_with_1h(m, 0, 0, 0, 1_000_000, 5_000_000);
        assert!((capped - one_h).abs() < 1e-9);
    }

    #[test]
    fn opus_costs_more_than_sonnet_more_than_haiku() {
        assert!(cost("claude-opus-4-8") > cost("claude-sonnet-4-6"));
        assert!(cost("claude-sonnet-4-6") > cost("claude-haiku-4-5"));
    }

    #[test]
    fn opus_rates_are_current_and_order_of_magnitude() {
        // Opus: $5 in + $25 out + $0.50 cache-read (0.1×5) + $6.25 cache-write (1.25×5)
        let c = cost("claude-opus-4-8");
        assert!((c - (5.0 + 25.0 + 0.5 + 6.25)).abs() < 1e-9, "got {c}");
        // Sanity: nowhere near the old stale $15/$75 over-bill.
        assert!(c < 40.0, "opus over-billing regression: {c}");
    }

    #[test]
    fn sonnet_and_haiku_rates() {
        // Sonnet: $3 + $15 + $0.30 + $3.75
        assert!((cost("claude-sonnet-4-6") - (3.0 + 15.0 + 0.3 + 3.75)).abs() < 1e-9);
        // Haiku: $1 + $5 + $0.10 + $1.25
        assert!((cost("claude-haiku-4-5") - (1.0 + 5.0 + 0.1 + 1.25)).abs() < 1e-9);
    }

    /// Haiku 5.5 is priced at $0.10/$0.50 up to a 100K-token prompt and
    /// $0.50/$2.50 above; it used to be billed as Haiku 4.5 ($1/$5).
    #[test]
    fn haiku_5_5_uses_its_own_two_prompt_length_cards() {
        let short = estimate_cost("claude-haiku-5-5", 60_000, 1_000_000, 30_000, 10_000);
        let want = 0.06 * 0.10 + 1.0 * 0.50 + 0.03 * 0.01 + 0.01 * 0.125;
        assert!((short - want).abs() < 1e-9, "{short} vs {want}");
        let long = estimate_cost("claude-haiku-5-5", 60_000, 1_000_000, 40_001, 0);
        let want = 0.06 * 0.50 + 1.0 * 2.50 + 0.040_001 * 0.05;
        assert!((long - want).abs() < 1e-9, "{long} vs {want}");
        assert!(is_priced("claude-haiku-5-5"));
        // Haiku 4.5 keeps its single card at any prompt length.
        assert!((estimate_cost("claude-haiku-4-5", 500_000, 0, 0, 0) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn fable_5_resolves_to_flagship_tier() {
        assert!(is_priced("claude-fable-5"));
        assert!(is_priced("claude-mythos-5"));
        // Fable: $10 + $50 + $1.00 + $12.50 — and dearer than Opus.
        assert!((cost("claude-fable-5") - (10.0 + 50.0 + 1.0 + 12.5)).abs() < 1e-9);
        assert!(cost("claude-fable-5") > cost("claude-opus-4-8"));
    }

    #[test]
    fn cache_tokens_are_priced() {
        // Cache-read and cache-write must contribute non-zero cost.
        let read_only = estimate_cost("claude-opus-4-8", 0, 0, 1_000_000, 0);
        let write_only = estimate_cost("claude-opus-4-8", 0, 0, 0, 1_000_000);
        assert!(
            (read_only - 0.5).abs() < 1e-9,
            "cache read unpriced: {read_only}"
        );
        assert!(
            (write_only - 6.25).abs() < 1e-9,
            "cache write unpriced: {write_only}"
        );
        // Cache write is the dearer of the two (1.25× vs 0.1× input).
        assert!(write_only > read_only);
    }

    #[test]
    fn unknown_model_hits_nonzero_fallback() {
        assert!(!is_priced("some-future-model-9"));
        // Fallback prices input+output at the Opus tier — definitely not $0.
        let c = estimate_cost("some-future-model-9", 1_000_000, 1_000_000, 0, 0);
        assert!(c > 0.0, "unknown model silently billed $0");
        assert!((c - 30.0).abs() < 1e-9, "fallback not at Opus tier: {c}");
    }

    #[test]
    fn current_models_match_published_prices() {
        // Opus 5.5: $4 + $20 + $0.20 cache read + $5 cache write (1.25×4).
        let c = cost("claude-opus-5-5");
        assert!((c - (4.0 + 20.0 + 0.2 + 5.0)).abs() < 1e-9, "opus 5.5: {c}");
        assert!((cost("claude-opus-5-5[1m]") - c).abs() < 1e-9);
        // Opus 5 keeps the $5/$25 card.
        assert!((cost("claude-opus-5") - (5.0 + 25.0 + 0.5 + 6.25)).abs() < 1e-9);
        // Sonnet 5.5 reads its cache at $0.10, Sonnet 5 at $0.20.
        for (m, read) in [("claude-sonnet-5-5", 0.1), ("claude-sonnet-5", 0.2)] {
            assert!((cost(m) - (2.0 + 10.0 + read + 2.5)).abs() < 1e-9, "{m}");
        }
        // Fable 5.1: $10 + $50 + $0.25 + $12.50; Fable 5 cache read is $1.
        assert!((cost("claude-fable-5-1") - (10.0 + 50.0 + 0.25 + 12.5)).abs() < 1e-9);
        assert!((cost("claude-mythos-5-1") - cost("claude-fable-5-1")).abs() < 1e-9);
        // Haiku 4.5 (dated id) stays $1/$5.
        assert!((cost("claude-haiku-4-5-20251001") - (1.0 + 5.0 + 0.1 + 1.25)).abs() < 1e-9);
    }

    /// The published table, row by row: input, 5-minute write, 1-hour write,
    /// cache read, output (see [`PRICED_AS_OF`]).
    #[test]
    fn every_current_claude_model_has_its_published_row() {
        for (model, row) in [
            ("claude-fable-5-2", [8.0, 10.0, 16.0, 0.20, 40.0]),
            ("claude-mythos-5-2", [8.0, 10.0, 16.0, 0.20, 40.0]),
            ("claude-fable-5-1", [10.0, 12.5, 20.0, 0.25, 50.0]),
            ("claude-fable-5", [10.0, 12.5, 20.0, 1.0, 50.0]),
            ("claude-opus-5-6", [4.0, 5.0, 8.0, 0.20, 20.0]),
            ("claude-opus-5-5", [4.0, 5.0, 8.0, 0.20, 20.0]),
            ("claude-opus-5", [5.0, 6.25, 10.0, 0.50, 25.0]),
            ("claude-opus-4-7", [5.0, 6.25, 10.0, 0.50, 25.0]),
            ("claude-sonnet-5-6", [2.0, 2.5, 4.0, 0.10, 10.0]),
            ("claude-sonnet-5-5", [2.0, 2.5, 4.0, 0.10, 10.0]),
            ("claude-sonnet-5", [2.0, 2.5, 4.0, 0.20, 10.0]),
            ("claude-sonnet-4-6", [3.0, 3.75, 6.0, 0.30, 15.0]),
            ("claude-haiku-4-5", [1.0, 1.25, 2.0, 0.10, 5.0]),
            // Prompts over 100K tokens; the short card has its own test.
            ("claude-haiku-5-5", [0.5, 0.625, 1.0, 0.05, 2.5]),
            // What a person picks runs the family's newest model.
            ("opus", [4.0, 5.0, 8.0, 0.20, 20.0]),
            ("opus[1m]", [4.0, 5.0, 8.0, 0.20, 20.0]),
            ("sonnet", [2.0, 2.5, 4.0, 0.10, 10.0]),
            ("fable", [8.0, 10.0, 16.0, 0.20, 40.0]),
            ("haiku", [0.5, 0.625, 1.0, 0.05, 2.5]),
        ] {
            const M: u64 = 1_000_000;
            let got = [
                estimate_cost(model, M, 0, 0, 0),
                estimate_cost(model, 0, 0, 0, M),
                estimate_cost_with_1h(model, 0, 0, 0, M, M),
                estimate_cost(model, 0, 0, M, 0),
                // Output alone never picks the long-prompt card.
                estimate_cost(model, M, M, 0, 0) - estimate_cost(model, M, 0, 0, 0),
            ];
            for (got, want) in got.iter().zip(row) {
                assert!((got - want).abs() < 1e-9, "{model}: {got} is not {want}");
            }
        }
    }

    /// Three real agent turns against what the CLI itself said they cost.
    #[test]
    fn a_turn_costs_what_the_cli_billed_for_it() {
        for (input, output, read, write, billed) in [
            (213_327, 2_945, 157_459, 55_860, 0.537_686_4),
            (97_099, 1_261, 60_993, 36_102, 0.326_626_7),
            (96_927, 1_321, 60_906, 36_017, 0.327_125_5),
        ] {
            let turn = otto_core::agent_runtime::TurnTokenUsage {
                input_tokens: input,
                output_tokens: output,
                cached_input_tokens: Some(read),
                cache_write_tokens: Some(write),
                cache_write_1h_tokens: Some(write),
                ..Default::default()
            };
            for model in ["claude-opus-5-6", "opus"] {
                let cost = estimate_turn_cost(model, &turn);
                assert!((cost - billed).abs() < 0.001, "{model}: {cost} vs {billed}");
            }
        }
    }

    #[test]
    fn legacy_opus_and_haiku_cards() {
        for m in [
            "claude-opus-4-20250514",
            "claude-opus-4-1",
            "claude-opus-4-1-20250805",
            "claude-3-opus-20240229",
        ] {
            assert!((cost(m) - (15.0 + 75.0 + 1.5 + 18.75)).abs() < 1e-9, "{m}");
        }
        for m in [
            "claude-opus-4-5",
            "claude-opus-4-5-20251101",
            "claude-opus-4-6",
            "claude-opus-4-8",
        ] {
            assert!((cost(m) - (5.0 + 25.0 + 0.5 + 6.25)).abs() < 1e-9, "{m}");
        }
        assert!((cost("claude-3-5-haiku-20241022") - (0.8 + 4.0 + 0.08 + 1.0)).abs() < 1e-9);
    }

    #[test]
    fn codex_and_mini_tiers_still_resolve() {
        assert!(is_priced("codex"));
        assert!(is_priced("gpt-4o-mini"));
        // -mini must beat the generic gpt tier.
        assert!(cost("gpt-4o-mini") < cost("gpt-4o"));
    }

    #[test]
    fn perf_guard_lookup_stack_ascii_fast_path() {
        assert!(lookup("CLAUDE-SONNET-5-20260101").is_some());
        assert!(lookup("CLAUDE-OPUS-4-6").is_some());
        assert!(lookup("unknown-model-xyz").is_none());
        let start = std::time::Instant::now();
        for _ in 0..20_000 {
            assert!(lookup("Claude-Sonnet-4-5-20250929").is_some());
        }
        assert!(
            start.elapsed() < std::time::Duration::from_millis(200),
            "20,000 stack-buffered pricing lookups took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn estimate_cost_saturates_extreme_token_counts_without_overflow() {
        let c = estimate_cost_with_1h(
            "claude-sonnet-4-5",
            u64::MAX,
            u64::MAX,
            u64::MAX,
            u64::MAX,
            u64::MAX,
        );
        assert!(c.is_finite() && c >= 0.0);
    }
}
