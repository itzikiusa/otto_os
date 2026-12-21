//! The context handed to another provider when a thread switches to it
//! (after T3 Code's portable handoffs: `ContextHandoffService.ts`,
//! `handoffBudget.ts`). A budgeted selection, not a summary:
//!
//! 1. **Destination-model-aware allowance**: scales the handoff budget to the
//!    destination model's context window (leaving headroom for system/tool
//!    schemas, output, and the incoming user prompt) rather than using one
//!    fixed constant for every model.
//! 2. **Pinned decisions & constraints first**: governing decisions (from
//!    session metadata, explicit options, or inline `[pin]` / `DECISION:` /
//!    `CONSTRAINT:` directives after the last `/clear`) are reserved before
//!    open plans or transcript turns, so long runs never crowd out an early
//!    governing rule. Under [`PinnedOverflowPolicy::PauseOnOverflow`], a
//!    switch pauses rather than silently dropping mandatory constraints.
//! 3. **Open plan, then whole recent turns**: newest turns first until the
//!    remaining allowance is spent — a turn is never cut mid-message. Per
//!    turn: the person's message, the agent's final answer, files changed,
//!    and a one-line tool-call count (tool output is never replayed).
//! 4. **Clear accounting**: every destination-aware build returns a
//!    [`HandoffPlan`] whose [`HandoffBudgetReport`] breaks down framing,
//!    pinned, plan, transcript, total, and remaining tokens, plus omitted
//!    pinned decisions and concise previews of omitted turns.

use std::collections::HashMap;
use std::fmt::Write as _;

use otto_core::agent_runtime::{
    AttachmentKind, ContextHandoff, PlanArtifact, PlanStepStatus, TurnItem, TurnItemKind,
    TurnItemStatus,
};
use serde::{Deserialize, Serialize};

/// T3 Code's default history allowance (`DEFAULT_HANDOFF_TOKEN_CAP`).
pub const BUDGET_TOKENS: usize = 16_000;

/// Minimum nominal handoff allowance before incoming-prompt pressure applies.
pub const MIN_HANDOFF_TOKENS: usize = 256;

/// Upper cap so massive 1M-token windows do not dump huge first prompts.
pub const MAX_HANDOFF_TOKENS: usize = 32_000;

/// Conservative fallback context window when a provider/model is unknown.
pub const DEFAULT_CONTEXT_WINDOW_TOKENS: usize = 128_000;

/// Fraction denominator of destination context window allocated to handoff (12.5%).
pub const HANDOFF_WINDOW_DIVISOR: usize = 8;

/// Cap on tokens reserved for model output and system/tool overhead.
pub const MAX_OUTPUT_HEADROOM_TOKENS: usize = 4_096;

const PINNED_HEADER: &str = "Pinned decisions & constraints (must be honored):\n";
const FOOTER: &str = "[End of handoff]";

/// Estimate BPE token count for `s` without invoking an external tokenizer.
///
/// Uses eighth-token fixed-point weights so ASCII prose stays close to ~4
/// chars/token while dense code/JSON punctuation (~2.67 chars/token), 2-byte
/// scripts (~1.33 chars/token), CJK/3-byte characters (~1.25 tokens/char), and
/// 4-byte emoji (~2 tokens/char) are not underestimated against tight model
/// budgets.
pub fn estimate_tokens(s: &str) -> usize {
    if s.is_empty() {
        return 0;
    }
    let mut eighths: usize = 0;
    for ch in s.chars() {
        eighths = eighths.saturating_add(match ch.len_utf8() {
            1 => {
                if ch.is_ascii_alphanumeric() || ch.is_ascii_whitespace() {
                    2 // 0.25 tokens/char (4 chars/token)
                } else {
                    3 // 0.375 tokens/char (~2.67 punctuation/code chars/token)
                }
            }
            2 => 6,  // 0.75 tokens/char (Latin extended, Cyrillic, Hebrew, Arabic)
            3 => 10, // 1.25 tokens/char (CJK, Hangul, Kana, box drawing)
            _ => 16, // 2.00 tokens/char (Emoji, supplementary planes)
        });
    }
    eighths.div_ceil(8)
}

/// Internal shorthand used throughout this module.
fn tokens(s: &str) -> usize {
    estimate_tokens(s)
}

/// Destination tokenizer family used to size a handoff accurately for the
/// target provider/model (OT-04.12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DestinationTokenizer {
    /// OpenAI `o200k_base` (GPT-4o, GPT-4.1, GPT-5, o1/o3/o4, Codex).
    OpenAiO200k,
    /// OpenAI `cl100k_base` (GPT-4, GPT-3.5).
    OpenAiCl100k,
    /// Anthropic Claude BPE tokenizer (Claude 3/4, Sonnet, Opus, Haiku).
    AnthropicClaude,
    /// Google Gemini / Gemma SentencePiece tokenizer.
    GeminiSentencePiece,
    /// Conservative generic fallback when destination tokenizer is unknown.
    GenericFallback,
}

impl DestinationTokenizer {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::OpenAiO200k => "openai:o200k_base",
            Self::OpenAiCl100k => "openai:cl100k_base",
            Self::AnthropicClaude => "anthropic:claude_bpe",
            Self::GeminiSentencePiece => "google:gemini_sentencepiece",
            Self::GenericFallback => "generic:bpe_fallback",
        }
    }

    /// True when a destination-specific tokenizer profile matched rather than
    /// falling back to the generic heuristic.
    pub fn is_destination_specific(self) -> bool {
        !matches!(self, Self::GenericFallback)
    }
}

/// Output of estimating text size with the destination tokenizer (OT-04.12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenizerEstimate {
    pub tokenizer: DestinationTokenizer,
    pub tokenizer_name: String,
    pub exact_match: bool,
    /// True when counted via calibrated pre-tokenization/subword rules rather
    /// than an external BPE vocabulary merge table.
    #[serde(default = "default_true_est")]
    pub is_estimate: bool,
    pub tokens: usize,
    pub fallback_tokens: usize,
    pub char_count: usize,
    pub byte_count: usize,
}

fn default_true_est() -> bool {
    true
}

/// Select the best available tokenizer profile for `(provider, model)`.
pub fn resolve_destination_tokenizer(provider: &str, model: Option<&str>) -> DestinationTokenizer {
    if let Some(raw) = model.map(str::trim).filter(|m| !m.is_empty()) {
        let m = raw.to_ascii_lowercase();
        if m.contains("claude") || m.contains("sonnet") || m.contains("opus") || m.contains("haiku")
        {
            return DestinationTokenizer::AnthropicClaude;
        }
        if m.contains("gemini") || m.contains("gemma") {
            return DestinationTokenizer::GeminiSentencePiece;
        }
        if m.contains("gpt-4o")
            || m.contains("gpt-4.1")
            || m.contains("gpt-4.5")
            || m.contains("gpt-5")
            || m.contains("codex")
            || has_model_segment(&m, "o1")
            || has_model_segment(&m, "o3")
            || has_model_segment(&m, "o4")
        {
            return DestinationTokenizer::OpenAiO200k;
        }
        if m.contains("gpt-4") || m.contains("gpt-3.5") {
            return DestinationTokenizer::OpenAiCl100k;
        }
    }

    match provider.trim().to_ascii_lowercase().as_str() {
        "claude" => DestinationTokenizer::AnthropicClaude,
        "codex" | "openai" => DestinationTokenizer::OpenAiO200k,
        "gemini" => DestinationTokenizer::GeminiSentencePiece,
        _ => DestinationTokenizer::GenericFallback,
    }
}

/// Count tokens for `s` using a destination-aware pre-tokenizer and subword
/// piece counter matching each tokenizer family's actual splitting rules
/// (contractions, leading-space words, 1–3 digit numeric chunks, whitespace
/// runs, punctuation/code operators, and UTF-8 multibyte pieces) (OT-04.12).
///
/// For `GenericFallback`, delegates to [`estimate_tokens`].
pub fn estimate_tokens_with_tokenizer(s: &str, tokenizer: DestinationTokenizer) -> usize {
    if s.is_empty() {
        return 0;
    }
    if tokenizer == DestinationTokenizer::GenericFallback {
        return estimate_tokens(s);
    }

    // Calibrated subword chunk size (chars per BPE token for long words/identifiers)
    // reflecting each vocabulary's density on English prose, code, and Unicode.
    let (word_chunk, punct_merge, ws_merge, cjk_per_char_num, cjk_per_char_den) = match tokenizer {
        DestinationTokenizer::OpenAiO200k => (6usize, 2usize, 4usize, 1usize, 1usize),
        DestinationTokenizer::OpenAiCl100k => (5usize, 1usize, 4usize, 3usize, 2usize),
        DestinationTokenizer::AnthropicClaude => (5usize, 1usize, 4usize, 4usize, 3usize),
        DestinationTokenizer::GeminiSentencePiece => (6usize, 2usize, 6usize, 1usize, 1usize),
        DestinationTokenizer::GenericFallback => unreachable!(),
    };

    let bytes = s.as_bytes();
    let mut i = 0usize;
    let mut total = 0usize;
    let mut cjk_count = 0usize;

    while i < bytes.len() {
        let ch = s[i..].chars().next().unwrap();
        let ch_len = ch.len_utf8();

        // 1. Contractions ('s, 't, 're, 've, 'm, 'll, 'd) -> 1 token
        if ch == '\'' {
            let rest = &s[i + 1..];
            let contraction_len = ["re", "ve", "ll", "RE", "VE", "LL"]
                .iter()
                .find(|c| rest.starts_with(*c))
                .map(|c| c.len())
                .or_else(|| {
                    ["s", "t", "m", "d", "S", "T", "M", "D"]
                        .iter()
                        .find(|c| rest.starts_with(*c))
                        .map(|c| c.len())
                });
            if let Some(clen) = contraction_len {
                total += 1;
                i += 1 + clen;
                continue;
            }
        }

        // 2. Single space + ASCII word (GPT/Claude/SentencePiece merge leading space into word)
        if ch == ' ' && i + 1 < bytes.len() && bytes[i + 1].is_ascii_alphabetic() {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
                end += 1;
            }
            let word_len = end - start;
            // Short common words (<= word_chunk + 2) are usually 1 token with leading space.
            let pieces = if word_len <= word_chunk + 2 {
                1
            } else {
                word_len.div_ceil(word_chunk)
            };
            total += pieces;
            i = end;
            continue;
        }

        // 3. ASCII alphabetic word (camelCase / snake_case split at boundaries)
        if ch.is_ascii_alphabetic() {
            let start = i;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_alphabetic() {
                // Split camelCase transitions (lowercase -> uppercase) like real BPE.
                if end > start
                    && bytes[end - 1].is_ascii_lowercase()
                    && bytes[end].is_ascii_uppercase()
                {
                    break;
                }
                end += 1;
            }
            let word_len = end - start;
            let pieces = if word_len <= word_chunk + 2 {
                1
            } else {
                word_len.div_ceil(word_chunk)
            };
            total += pieces;
            i = end;
            continue;
        }

        // 4. Digits: o200k / cl100k group 1-3 digits per token; SentencePiece 1-2 digits.
        if ch.is_ascii_digit() {
            let start = i;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let digits = end - start;
            let group = if tokenizer == DestinationTokenizer::GeminiSentencePiece {
                2
            } else {
                3
            };
            total += digits.div_ceil(group);
            i = end;
            continue;
        }

        // 5. Whitespace runs (newlines separate; spaces merge up to ws_merge)
        if ch == '\n' || ch == '\r' {
            let mut end = i;
            while end < bytes.len() && (bytes[end] == b'\n' || bytes[end] == b'\r') {
                end += 1;
            }
            total += (end - i).div_ceil(2);
            i = end;
            continue;
        }
        if ch.is_ascii_whitespace() {
            let mut end = i;
            while end < bytes.len()
                && bytes[end].is_ascii_whitespace()
                && bytes[end] != b'\n'
                && bytes[end] != b'\r'
            {
                end += 1;
            }
            total += (end - i).div_ceil(ws_merge);
            i = end;
            continue;
        }

        // 6. ASCII punctuation / operators (grouped per tokenizer density)
        if ch.is_ascii_punctuation() {
            let mut end = i;
            while end < bytes.len() && bytes[end].is_ascii_punctuation() {
                end += 1;
            }
            total += (end - i).div_ceil(punct_merge);
            i = end;
            continue;
        }

        // 7. Non-ASCII Unicode
        match ch_len {
            2 => total += 1, // Latin extended / Cyrillic / Hebrew / Arabic char piece
            3 => cjk_count += 1,
            _ => total += 2, // Emoji / 4-byte supplementary codepoints
        }
        i += ch_len;
    }

    if cjk_count > 0 {
        total += (cjk_count * cjk_per_char_num).div_ceil(cjk_per_char_den);
    }

    total.max(1)
}

/// Byte-pair encoding (BPE) vocabulary + merge table for exact destination
/// tokenization when a tokenizer vocabulary is available (OT-04.12).
#[derive(Debug, Clone)]
pub struct BpeVocabulary {
    pub name: String,
    /// Ordered merge ranks: `(left_bytes, right_bytes) -> rank` (lower rank merges first).
    merges: std::collections::HashMap<(Vec<u8>, Vec<u8>), usize>,
}

impl BpeVocabulary {
    /// Construct a BPE tokenizer from an ordered list of `(left, right)` byte-pair merges.
    pub fn from_merges<I, L, R>(name: impl Into<String>, ordered_merges: I) -> Self
    where
        I: IntoIterator<Item = (L, R)>,
        L: Into<Vec<u8>>,
        R: Into<Vec<u8>>,
    {
        let mut merges = std::collections::HashMap::new();
        for (rank, (l, r)) in ordered_merges.into_iter().enumerate() {
            merges.insert((l.into(), r.into()), rank);
        }
        Self {
            name: name.into(),
            merges,
        }
    }

    /// Encode `text` into exact BPE byte-pair pieces using greedy lowest-rank merges.
    pub fn encode_pieces(&self, text: &str) -> Vec<Vec<u8>> {
        if text.is_empty() {
            return Vec::new();
        }
        let mut pieces: Vec<Vec<u8>> = text.as_bytes().iter().map(|&b| vec![b]).collect();
        while pieces.len() >= 2 {
            let mut best_rank: Option<(usize, usize)> = None;
            for i in 0..pieces.len() - 1 {
                if let Some(&rank) = self.merges.get(&(pieces[i].clone(), pieces[i + 1].clone())) {
                    if best_rank.is_none_or(|(br, _)| rank < br) {
                        best_rank = Some((rank, i));
                    }
                }
            }
            let Some((_, idx)) = best_rank else {
                break;
            };
            let right = pieces.remove(idx + 1);
            pieces[idx].extend_from_slice(&right);
        }
        pieces
    }

    /// Exact BPE token count for `text` under this vocabulary.
    pub fn count_tokens(&self, text: &str) -> usize {
        self.encode_pieces(text).len()
    }
}

/// Count tokens with an explicit destination BPE vocabulary when loaded,
/// reporting `exact_match: true, is_estimate: false`, or falling back cleanly
/// to the calibrated pre-tokenizer estimate with `exact_match: false,
/// is_estimate: true` (OT-04.12).
pub fn estimate_tokens_with_bpe_or_fallback(
    s: &str,
    provider: &str,
    model: Option<&str>,
    bpe: Option<&BpeVocabulary>,
) -> TokenizerEstimate {
    let tokenizer = resolve_destination_tokenizer(provider, model);
    let fallback_tokens = estimate_tokens(s);
    if let Some(vocab) = bpe {
        let tokens = vocab.count_tokens(s);
        return TokenizerEstimate {
            tokenizer,
            tokenizer_name: vocab.name.clone(),
            exact_match: true,
            is_estimate: false,
            tokens,
            fallback_tokens,
            char_count: s.chars().count(),
            byte_count: s.len(),
        };
    }
    let tokens = if tokenizer.is_destination_specific() {
        estimate_tokens_with_tokenizer(s, tokenizer)
    } else {
        fallback_tokens
    };
    let tokenizer_name = if tokenizer.is_destination_specific() {
        format!("{} (fallback estimate)", tokenizer.as_str())
    } else {
        tokenizer.as_str().to_string()
    };
    TokenizerEstimate {
        tokenizer,
        tokenizer_name,
        // Without a loaded BPE vocabulary & merge table, never claim an exact
        // tokenizer match — label the calibrated heuristic honestly as an estimate.
        exact_match: false,
        is_estimate: true,
        tokens,
        fallback_tokens,
        char_count: s.chars().count(),
        byte_count: s.len(),
    }
}

/// Estimate handoff text size using the destination tokenizer where available,
/// falling back cleanly to [`estimate_tokens`] otherwise (OT-04.12).
pub fn estimate_tokens_for_destination(
    s: &str,
    provider: &str,
    model: Option<&str>,
) -> TokenizerEstimate {
    estimate_tokens_with_bpe_or_fallback(s, provider, model, None)
}

/// Whether `(provider, model)` supports image/vision inputs for explicit
/// handoff image reattachment (OT-04.05).
pub fn model_supports_vision(provider: &str, model: Option<&str>) -> bool {
    if let Some(raw) = model.map(str::trim).filter(|m| !m.is_empty()) {
        let m = raw.to_ascii_lowercase();
        // Explicitly text-only model families.
        if m.contains("gpt-3.5")
            || m.contains("o1-mini")
            || m.contains("codestral")
            || m.contains("deepseek-r1")
            || m.contains("deepseek-coder")
            || m.contains("text-only")
            || m.contains("llama-3-8b")
            || m.contains("llama-2")
            || m.contains("gemma-2")
            || m.contains("mistral-7b")
            || m.contains("phi-3-mini")
        {
            return false;
        }
        if m.contains("claude")
            || m.contains("sonnet")
            || m.contains("opus")
            || m.contains("haiku")
            || m.contains("gpt-4o")
            || m.contains("gpt-4.1")
            || m.contains("gpt-4.5")
            || m.contains("gpt-5")
            || m.contains("codex")
            || m.contains("gemini")
            || m.contains("grok-2")
            || m.contains("grok-3")
            || m.contains("vision")
            || m.contains("vl")
        {
            return true;
        }
        if m == "gpt-4" || m.starts_with("gpt-4-32k") || m.starts_with("gpt-4-0613") {
            return false;
        }
    }

    match provider.trim().to_ascii_lowercase().as_str() {
        "claude" | "codex" | "gemini" | "agy" => true,
        "grok" | "opencode" | "muse" => true,
        "pi" => false,
        _ => false,
    }
}

/// Reference to an image attachment discovered in a conversation turn (OT-04.05).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnImageRef {
    pub attachment_id: String,
    pub turn_id: String,
    pub turn_number: u32,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// An image attachment explicitly selected for reattachment to a vision-capable
/// destination model (OT-04.05).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReattachedImageRef {
    pub attachment_id: String,
    pub turn_id: String,
    pub turn_number: u32,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// An explicitly selected image that could not be reattached (for example,
/// because the destination model lacks vision support) (OT-04.05).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedImageReattach {
    pub attachment_id: String,
    pub turn_id: String,
    pub turn_number: u32,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub reason: String,
}

/// Destination provider/model information used to derive a safe handoff budget.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DestinationTarget {
    /// Destination provider slug (e.g. `"claude"`, `"codex"`, `"gemini"`).
    pub provider: String,
    /// Optional destination model ID (e.g. `"gpt-4"`, `"gpt-4-32k"`, `"sonnet"`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional known/observed context window (e.g. from `ThreadTokenUsage.max_tokens`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window_override: Option<usize>,
    /// Optional explicit cap on handoff tokens (for policy limits or tight-budget tests).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_handoff_tokens_override: Option<usize>,
    /// Estimated tokens in the incoming user prompt that follows the handoff block.
    #[serde(default)]
    pub incoming_prompt_tokens: usize,
}

impl DestinationTarget {
    pub fn new(provider: impl Into<String>, model: Option<String>) -> Self {
        Self {
            provider: provider.into(),
            model,
            context_window_override: None,
            max_handoff_tokens_override: None,
            incoming_prompt_tokens: 0,
        }
    }

    fn label(&self) -> String {
        match self
            .model
            .as_deref()
            .map(str::trim)
            .filter(|m| !m.is_empty())
        {
            Some(m) => format!("{} / {m}", self.provider),
            None => self.provider.clone(),
        }
    }
}

/// Computed handoff token allowance for a destination model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct DestinationAllowance {
    /// Resolved destination model context window in tokens.
    pub context_window_tokens: usize,
    /// Tokens reserved for model output and system/tool overhead.
    pub headroom_tokens: usize,
    /// Tokens occupied by the incoming user prompt (which follows the block whole).
    pub incoming_prompt_tokens: usize,
    /// Maximum total tokens allowed for the rendered handoff block.
    pub handoff_tokens: usize,
}

/// Parse explicit window size suffixes embedded in a model identifier, such as
/// `gpt-4-32k`, `llama-3-8b-8k`, `qwen-16k`, or `claude-sonnet-4[1m]`.
fn parse_explicit_window_hint(model_lower: &str) -> Option<usize> {
    for tok in model_lower.split(['-', '_', ':', '/', '[', ']', '(', ')', ' ']) {
        if let Some(n) = tok
            .strip_suffix('k')
            .and_then(|num| num.parse::<usize>().ok())
            .filter(|n| (1..=2_048).contains(n))
        {
            return Some(if n.is_power_of_two() {
                n.saturating_mul(1_024)
            } else {
                n.saturating_mul(1_000)
            });
        }
        if let Some(n) = tok
            .strip_suffix('m')
            .and_then(|num| num.parse::<usize>().ok())
            .filter(|n| (1..=10).contains(n))
        {
            return Some(n.saturating_mul(1_000_000));
        }
    }
    None
}

fn has_model_segment(model_lower: &str, needle: &str) -> bool {
    model_lower
        .split(['-', '_', ':', '/', ' '])
        .any(|seg| seg == needle)
}

/// Resolve a conservative context window (in tokens) for `(provider, model)`.
pub fn model_context_window(provider: &str, model: Option<&str>) -> usize {
    if let Some(raw) = model.map(str::trim).filter(|m| !m.is_empty()) {
        let m = raw.to_ascii_lowercase();
        if let Some(explicit) = parse_explicit_window_hint(&m) {
            return explicit;
        }
        // OpenAI / Codex families (most specific first)
        if m.contains("gpt-3.5") {
            return 16_384;
        }
        if m.contains("gpt-4.1") {
            return 1_000_000;
        }
        if m.contains("gpt-4o") || m.contains("gpt-4-turbo") || m.contains("gpt-4.5") {
            return 128_000;
        }
        if m.contains("gpt-4") {
            return 8_192;
        }
        if m.contains("gpt-5-nano") || m.contains("gpt-5-mini") || m.contains("codex-mini") {
            return 128_000;
        }
        if m.contains("gpt-5") || m.contains("codex") {
            return 256_000;
        }
        if m.contains("o1-mini") {
            return 128_000;
        }
        if has_model_segment(&m, "o1") || has_model_segment(&m, "o3") || has_model_segment(&m, "o4")
        {
            return 200_000;
        }
        if m.contains("gpt-oss") {
            return 128_000;
        }
        // Anthropic Claude families
        if m.contains("claude-2.0") || m.contains("claude-2") {
            return 100_000;
        }
        if m.contains("claude") || m.contains("opus") || m.contains("sonnet") || m.contains("haiku")
        {
            return 200_000;
        }
        // Google Gemini families
        if m.contains("gemini-1.0") || m == "gemini-pro" {
            return 32_768;
        }
        if m.contains("gemini") {
            return 1_000_000;
        }
        // xAI Grok families
        if m.contains("grok-1") || m.contains("grok-beta") {
            return 32_768;
        }
        if m.contains("grok-2") || m.contains("grok-3") {
            return 131_072;
        }
        if m.contains("grok") {
            return 256_000;
        }
        // Open-weights & local models (Pi / OpenCode / Muse / Ollama)
        if m.contains("gemma-2") || m.contains("gemma2") {
            return 8_192;
        }
        if m.contains("llama-3.1")
            || m.contains("llama-3.2")
            || m.contains("llama-3.3")
            || m.contains("llama3.1")
            || m.contains("llama3.2")
            || m.contains("llama3.3")
            || m.contains("llama-4")
            || m.contains("llama4")
        {
            return 128_000;
        }
        if m.contains("llama-3")
            || m.contains("llama3")
            || m.contains("llama-2")
            || m.contains("llama2")
        {
            return 8_192;
        }
        if m.contains("phi-3") || m.contains("phi3") || m.contains("phi-4") || m.contains("phi4") {
            return 16_384;
        }
        if m.contains("mistral-7b") || m.contains("mixtral") || m.contains("codestral") {
            return 32_768;
        }
        if m.contains("qwen") || m.contains("deepseek") {
            return 65_536;
        }
    }

    match provider.trim().to_ascii_lowercase().as_str() {
        "claude" => 200_000,
        "codex" => 200_000,
        "gemini" => 1_000_000,
        "agy" => 200_000,
        "grok" => 131_072,
        "opencode" | "pi" | "muse" => 128_000,
        _ => DEFAULT_CONTEXT_WINDOW_TOKENS,
    }
}

/// Compute the destination model's handoff token allowance.
pub fn destination_allowance(target: &DestinationTarget) -> DestinationAllowance {
    let context_window = target
        .context_window_override
        .filter(|&w| w > 0)
        .unwrap_or_else(|| model_context_window(&target.provider, target.model.as_deref()));

    let headroom_tokens = (context_window / 4).min(MAX_OUTPUT_HEADROOM_TOKENS);
    let scaled =
        (context_window / HANDOFF_WINDOW_DIVISOR).clamp(MIN_HANDOFF_TOKENS, MAX_HANDOFF_TOKENS);
    let remaining_window = context_window
        .saturating_sub(headroom_tokens)
        .saturating_sub(target.incoming_prompt_tokens);

    let mut handoff_tokens = scaled.min(remaining_window);
    if let Some(cap) = target.max_handoff_tokens_override {
        handoff_tokens = handoff_tokens.min(cap);
    }

    DestinationAllowance {
        context_window_tokens: context_window,
        headroom_tokens,
        incoming_prompt_tokens: target.incoming_prompt_tokens,
        handoff_tokens,
    }
}

/// A governing decision or constraint prioritized ahead of older transcript
/// turns during a provider switch or context recovery handoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinnedDecision {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub text: String,
    /// Provenance such as `"session_meta"` or `"turn:t1"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    /// Mandatory decisions pause a switch under [`PinnedOverflowPolicy::PauseOnOverflow`]
    /// if they cannot fit within the destination allowance.
    #[serde(default = "default_true")]
    pub mandatory: bool,
}

fn default_true() -> bool {
    true
}

impl PinnedDecision {
    pub fn mandatory(text: impl Into<String>) -> Self {
        Self {
            id: None,
            text: text.into(),
            source: None,
            mandatory: true,
        }
    }

    pub fn advisory(text: impl Into<String>) -> Self {
        Self {
            id: None,
            text: text.into(),
            source: None,
            mandatory: false,
        }
    }
}

/// Extract pinned decisions stored in `RuntimeSession::meta["pinned_decisions"]`.
///
/// Accepts either plain strings or objects `{ id?, text, source?, mandatory? }`.
pub fn pinned_decisions_from_meta(meta: Option<&serde_json::Value>) -> Vec<PinnedDecision> {
    let Some(arr) = meta
        .and_then(|m| m.get("pinned_decisions"))
        .and_then(serde_json::Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for entry in arr {
        match entry {
            serde_json::Value::String(s) => {
                let text = s.trim();
                if !text.is_empty() {
                    out.push(PinnedDecision {
                        id: None,
                        text: text.to_string(),
                        source: Some("session_meta".into()),
                        mandatory: true,
                    });
                }
            }
            serde_json::Value::Object(obj) => {
                let Some(text) = obj
                    .get("text")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let id = obj
                    .get("id")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string);
                let source = obj
                    .get("source")
                    .and_then(serde_json::Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
                    .or_else(|| Some("session_meta".into()));
                let mandatory = obj
                    .get("mandatory")
                    .and_then(serde_json::Value::as_bool)
                    .unwrap_or(true);
                out.push(PinnedDecision {
                    id,
                    text: text.to_string(),
                    source,
                    mandatory,
                });
            }
            _ => {}
        }
    }
    out
}

/// How the builder responds when mandatory pinned decisions exceed the
/// destination model's available handoff allowance.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PinnedOverflowPolicy {
    /// Pause the handoff rather than silently dropping mandatory constraints.
    #[default]
    PauseOnOverflow,
    /// Pack as many whole pinned decisions as fit within the allowance without
    /// exceeding it, reporting exact omission statistics.
    TruncateWithStats,
}

/// Configuration for destination-model-aware handoff assembly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffOptions {
    pub destination: DestinationTarget,
    /// Explicit pinned decisions (e.g. from `RuntimeSession::meta` or caller).
    #[serde(default)]
    pub pinned_decisions: Vec<PinnedDecision>,
    /// Also extract inline `[pin]` / `[decision]` / `[constraint]` / `PIN:` /
    /// `DECISION:` / `CONSTRAINT:` directives from completed user messages
    /// after the last plain `/clear`.
    #[serde(default = "default_true")]
    pub extract_inline_pins: bool,
    /// Optional cap on tokens allocated to pinned decisions (bounded overflow
    /// protection). `None` lets pinned decisions use up to the full available
    /// content budget before transcript turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_pinned_tokens: Option<usize>,
    /// Behavior when mandatory pinned decisions exceed the available allowance.
    #[serde(default)]
    pub overflow_policy: PinnedOverflowPolicy,
    /// 1-based turn numbers explicitly excluded from transfer (OT-04.13).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_turn_numbers: Vec<u32>,
    /// Specific turn IDs explicitly excluded from transfer (OT-04.13).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_turn_ids: Vec<String>,
    /// Attachment IDs of images explicitly selected for reattachment when the
    /// destination supports vision (OT-04.05). Unselected images are never
    /// automatically reattached.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reattach_image_ids: Vec<String>,
    /// Optional explicit override for destination vision support (OT-04.05).
    /// `None` derives support from `(destination.provider, destination.model)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_supports_vision: Option<bool>,
}

impl Default for HandoffOptions {
    fn default() -> Self {
        Self {
            destination: DestinationTarget::default(),
            pinned_decisions: Vec::new(),
            extract_inline_pins: true,
            max_pinned_tokens: None,
            overflow_policy: PinnedOverflowPolicy::PauseOnOverflow,
            excluded_turn_numbers: Vec::new(),
            excluded_turn_ids: Vec::new(),
            reattach_image_ids: Vec::new(),
            target_supports_vision: None,
        }
    }
}

impl HandoffOptions {
    pub fn for_target(destination: DestinationTarget) -> Self {
        Self {
            destination,
            ..Self::default()
        }
    }
}

/// Concise preview of an omitted earlier turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmittedTurnPreview {
    /// 1-based turn number within the current context (since last `/clear`).
    pub turn_number: u32,
    pub provider: String,
    pub estimated_tokens: usize,
    pub summary: String,
    pub files_changed: usize,
}

/// Record of a pinned decision that could not fit within the handoff allowance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OmittedPinnedDecision {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    pub mandatory: bool,
    pub estimated_tokens: usize,
}

/// Detailed accounting of reserved vs transcript tokens and any truncation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffBudgetReport {
    pub allowance: DestinationAllowance,
    /// Tokens consumed by the handoff wrapper (header, budget line, notices, footer).
    pub framing_tokens: usize,
    /// Tokens reserved and included for kept pinned decisions.
    pub pinned_reserved_tokens: usize,
    /// Total tokens required to render all unique pinned decisions.
    pub pinned_required_tokens: usize,
    /// Total tokens required to render all mandatory pinned decisions.
    pub mandatory_pinned_required_tokens: usize,
    /// Tokens used by the open plan (0 if none or omitted).
    pub plan_tokens: usize,
    /// Tokens used by kept transcript turns.
    pub transcript_tokens: usize,
    /// Total tokens in the rendered handoff block (`estimate_tokens(&handoff.text)`).
    pub total_tokens: usize,
    /// Unused tokens remaining under `allowance.handoff_tokens`.
    pub remaining_tokens: usize,
    pub pinned_kept: u32,
    pub pinned_omitted: u32,
    pub mandatory_pinned_omitted: u32,
    pub plan_omitted: bool,
    pub turns_kept: u32,
    pub turns_omitted: u32,
    /// Turns explicitly excluded by the user from provider transfer (OT-04.13).
    #[serde(default)]
    pub turns_excluded: u32,
    /// True when any pinned decision, open plan, or turn was omitted.
    pub truncated: bool,
    /// True when mandatory pinned decisions exceeded the allowance under
    /// [`PinnedOverflowPolicy::PauseOnOverflow`].
    pub paused_for_overflow: bool,
    /// Tokens by which required mandatory context exceeds the available budget.
    pub overflow_tokens: usize,
    /// Destination tokenizer name used for destination-accurate sizing (OT-04.12).
    #[serde(default)]
    pub tokenizer_name: String,
    /// True when a destination-specific tokenizer was matched (OT-04.12).
    #[serde(default)]
    pub tokenizer_exact: bool,
    /// Token estimate of the rendered handoff using the destination tokenizer (OT-04.12).
    #[serde(default)]
    pub destination_estimated_tokens: usize,
    /// Whether the destination model supports vision inputs (OT-04.05).
    #[serde(default)]
    pub target_supports_vision: bool,
    #[serde(default)]
    pub omitted_pinned: Vec<OmittedPinnedDecision>,
    #[serde(default)]
    pub omitted_turn_previews: Vec<OmittedTurnPreview>,
    /// Previews of turns explicitly excluded from transfer (OT-04.13).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub excluded_turn_previews: Vec<OmittedTurnPreview>,
    /// All image attachments present across eligible turns (OT-04.05).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub available_images: Vec<TurnImageRef>,
    /// Explicitly selected images reattached to a vision-capable target (OT-04.05).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reattached_images: Vec<ReattachedImageRef>,
    /// Explicitly selected images blocked because target lacks vision (OT-04.05).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_image_reattachments: Vec<BlockedImageReattach>,
}

/// Result of building or previewing a destination-aware context handoff.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffPlan {
    pub handoff: ContextHandoff,
    pub report: HandoffBudgetReport,
}

impl HandoffPlan {
    /// Human-readable conflict explanation when the handoff paused due to
    /// mandatory pinned decisions exceeding the destination model's allowance.
    pub fn pause_reason(&self) -> Option<String> {
        if !self.report.paused_for_overflow {
            return None;
        }
        let target = match self.handoff.to_model.as_deref() {
            Some(m) if !m.is_empty() => format!("{} ({m})", self.handoff.to_provider),
            _ => self.handoff.to_provider.clone(),
        };
        Some(format!(
            "Handoff paused for {target}: {} mandatory pinned decision(s) need {} token(s) \
             (plus framing), exceeding the {}-token handoff allowance (context window {} tokens) \
             by {} token(s). Switch to a model with a larger context window or unpin non-essential \
             constraints.",
            self.report.mandatory_pinned_omitted,
            self.report.mandatory_pinned_required_tokens,
            self.report.allowance.handoff_tokens,
            self.report.allowance.context_window_tokens,
            self.report.overflow_tokens,
        ))
    }
}

#[derive(Default)]
struct Turn<'a> {
    /// Source turn identifier (for explicit exclusion and image attribution).
    turn_id: &'a str,
    /// The agent that ran it (after several switches, they differ).
    by: String,
    users: Vec<&'a str>,
    images: u32,
    image_refs: Vec<TurnImageRef>,
    answer: Option<&'a str>,
    files: Vec<&'a str>,
    commands: u32,
    tools: u32,
    subagents: u32,
    errors: Vec<&'a str>,
}

impl Turn<'_> {
    fn render(&self) -> String {
        let mut s = String::with_capacity(128);
        if self.users.is_empty() {
            s.push_str("(The agent continued on its own.)\n");
        }
        for t in &self.users {
            let _ = writeln!(s, "Person: {t}");
        }
        if self.images > 0 {
            let _ = writeln!(
                s,
                "({} image(s) were attached here; they are not handed over.)",
                self.images
            );
        }
        let mut any_work = false;
        for (n, what) in [
            (self.commands, "command"),
            (self.tools, "other tool call"),
            (self.subagents, "subagent"),
        ] {
            if n > 0 {
                if !any_work {
                    s.push_str("Agent work: ");
                    any_work = true;
                } else {
                    s.push_str(", ");
                }
                let _ = write!(s, "{n} {what}{}", if n == 1 { "" } else { "s" });
            }
        }
        if any_work {
            s.push('\n');
        }
        if !self.files.is_empty() {
            s.push_str("Files changed: ");
            for (idx, f) in self.files.iter().enumerate() {
                if idx > 0 {
                    s.push_str(", ");
                }
                s.push_str(f);
            }
            s.push('\n');
        }
        for e in &self.errors {
            let _ = writeln!(s, "Error: {e}");
        }
        if let Some(a) = self.answer {
            let _ = writeln!(s, "Agent: {a}");
        }
        s
    }

    fn preview_summary(&self) -> String {
        if let Some(u) = self.users.first() {
            return format!("Person: {}", truncate_preview(u, 100));
        }
        if let Some(a) = self.answer {
            return format!("Agent: {}", truncate_preview(a, 100));
        }
        if !self.files.is_empty() {
            return format!(
                "Files changed: {}",
                truncate_preview(&self.files.join(", "), 100)
            );
        }
        "(agent activity)".to_string()
    }
}

fn truncate_preview(raw: &str, max_chars: usize) -> String {
    let first_line = raw
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    let mut chars = first_line.chars();
    let prefix: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

/// A provider slug as a person reads it; a named account keeps its slug.
fn name(slug: &str) -> String {
    otto_core::agent_runtime::RuntimeProvider::parse(slug).map_or_else(
        || slug.to_string(),
        |p| crate::driver::provider_name(p).to_string(),
    )
}

/// The open plan (a step not completed), the latest one.
fn open_plan<'a>(
    plans: impl Iterator<Item = &'a PlanArtifact>,
    order: &HashMap<&str, usize>,
) -> Option<String> {
    let plan = plans
        // A plan in the projection may precede the user's last /clear.
        .filter(|p| {
            p.turn_id
                .as_deref()
                .is_some_and(|id| order.contains_key(id))
        })
        .filter(|p| {
            p.steps
                .iter()
                .any(|s| s.status != PlanStepStatus::Completed)
        })
        .max_by_key(|p| p.turn_id.as_deref().and_then(|t| order.get(t)).copied())?;
    let mut s = String::with_capacity(64 + plan.steps.len() * 48);
    s.push_str("Open plan:\n");
    if let Some(e) = &plan.explanation {
        let _ = writeln!(s, "{e}");
    }
    for step in &plan.steps {
        let mark = match step.status {
            PlanStepStatus::Completed => "x",
            PlanStepStatus::Running => "~",
            PlanStepStatus::Pending => " ",
        };
        let _ = writeln!(s, "- [{mark}] {}", step.text);
    }
    Some(s)
}

fn strip_pin_prefix(line: &str) -> Option<&str> {
    let lower = line.to_ascii_lowercase();
    for tag in ["[pin]", "[pinned]", "[decision]", "[constraint]"] {
        if lower.starts_with(tag) {
            let rest = line[tag.len()..].trim_start();
            let rest = rest.strip_prefix(':').map(str::trim_start).unwrap_or(rest);
            return Some(rest);
        }
    }
    for tag in ["pin:", "pinned:", "decision:", "constraint:"] {
        if lower.starts_with(tag) {
            return Some(line[tag.len()..].trim_start());
        }
    }
    None
}

fn extract_inline_pinned_decisions(turn_id: &str, text: &str) -> Vec<PinnedDecision> {
    let mut out = Vec::new();
    for raw_line in text.lines() {
        let line = raw_line.trim();
        let line = line
            .strip_prefix("- ")
            .or_else(|| line.strip_prefix("* "))
            .map(str::trim_start)
            .unwrap_or(line);
        let Some(body) = strip_pin_prefix(line) else {
            continue;
        };
        if !body.is_empty() {
            out.push(PinnedDecision {
                id: None,
                text: body.to_string(),
                source: Some(format!("turn:{turn_id}")),
                mandatory: true,
            });
        }
    }
    out
}

/// Preserve exact case and meaningful internal whitespace when deduplicating
/// pinned decisions so case-sensitive paths (e.g. `src/Foo.rs` vs `src/foo.rs`)
/// and distinct whitespace-significant rules never collide (OT-04.01).
fn normalize_pin_key(text: &str) -> String {
    text.replace("\r\n", "\n")
        .lines()
        .map(str::trim_end)
        .collect::<Vec<_>>()
        .join("\n")
        .trim()
        .to_string()
}

fn merge_pinned_decisions(
    explicit: &[PinnedDecision],
    inline: Vec<PinnedDecision>,
) -> Vec<PinnedDecision> {
    let mut merged: Vec<PinnedDecision> = Vec::new();
    let mut seen: HashMap<String, usize> = HashMap::new();
    for pin in explicit.iter().cloned().chain(inline) {
        let trimmed = pin.text.trim();
        if trimmed.is_empty() {
            continue;
        }
        let key = normalize_pin_key(trimmed);
        if let Some(&idx) = seen.get(&key) {
            if pin.mandatory {
                merged[idx].mandatory = true;
            }
            if merged[idx].id.is_none() && pin.id.is_some() {
                merged[idx].id = pin.id;
            }
        } else {
            let idx = merged.len();
            seen.insert(key, idx);
            merged.push(PinnedDecision {
                id: pin.id,
                text: trimmed.to_string(),
                source: pin.source,
                mandatory: pin.mandatory,
            });
        }
    }
    merged
}

fn format_pinned_bullet(d: &PinnedDecision) -> String {
    let mut out = String::new();
    let mut lines = d.text.lines().map(str::trim).filter(|l| !l.is_empty());
    if let Some(first) = lines.next() {
        let _ = writeln!(out, "- {first}");
        for cont in lines {
            let _ = writeln!(out, "  {cont}");
        }
    }
    out
}

fn render_pinned_block(decisions: &[&PinnedDecision]) -> Option<String> {
    if decisions.is_empty() {
        return None;
    }
    let mut s = String::from(PINNED_HEADER);
    for d in decisions {
        s.push_str(&format_pinned_bullet(d));
    }
    Some(s)
}

fn collect_turns<'a>(
    items: impl Iterator<Item = &'a TurnItem>,
    from_name: &str,
    extract_inline_pins: bool,
) -> (Vec<Turn<'a>>, HashMap<&'a str, usize>, Vec<PinnedDecision>) {
    let mut items: Vec<&TurnItem> = items.collect();
    items.sort_by_key(|i| i.ordinal);
    if let Some(cut) = items
        .iter()
        .rposition(|i| matches!(i.kind, TurnItemKind::SessionBoundary { handoff: None }))
    {
        items.drain(..cut);
    }
    // Who ran each turn: the first handoff's sender, then each handoff's receiver.
    let mut by = items
        .iter()
        .find_map(|i| match &i.kind {
            TurnItemKind::SessionBoundary { handoff: Some(h) } => Some(name(&h.from_provider)),
            _ => None,
        })
        .unwrap_or_else(|| from_name.to_string());
    let mut order: HashMap<&'a str, usize> = HashMap::new();
    let mut turns: Vec<Turn<'a>> = Vec::new();
    let mut inline_pins: Vec<PinnedDecision> = Vec::new();

    for i in &items {
        if let TurnItemKind::SessionBoundary { handoff: Some(h) } = &i.kind {
            by = name(&h.to_provider);
        }
        let Some(tid) = i.turn_id.as_deref() else {
            continue;
        };
        let n = *order.entry(tid).or_insert_with(|| {
            turns.push(Turn {
                turn_id: tid,
                by: by.clone(),
                ..Turn::default()
            });
            turns.len() - 1
        });
        let t = &mut turns[n];
        // A subagent's own activity is the subagent's, counted once.
        if i.parent_item_id.is_some() {
            continue;
        }
        match &i.kind {
            // A steer is another instruction, not a replacement for the
            // prompt that began the turn. Skip rejected or unconfirmed ones.
            TurnItemKind::UserMessage { text, attachments }
                if i.status == TurnItemStatus::Completed =>
            {
                t.users.push(text);
                for att in attachments
                    .iter()
                    .filter(|a| a.kind == AttachmentKind::Image)
                {
                    t.images += 1;
                    t.image_refs.push(TurnImageRef {
                        attachment_id: att.id.clone(),
                        turn_id: tid.to_string(),
                        turn_number: 0, // filled once empty turns are filtered
                        mime: att.mime.clone(),
                        name: att.name.clone(),
                    });
                }
                if extract_inline_pins {
                    inline_pins.extend(extract_inline_pinned_decisions(tid, text));
                }
            }
            TurnItemKind::AssistantMessage { text, .. } if !text.trim().is_empty() => {
                t.answer = Some(text);
            }
            TurnItemKind::FileChange { file_name, .. } => {
                if !t.files.contains(&file_name.as_str()) {
                    t.files.push(file_name);
                }
            }
            TurnItemKind::CommandExecution { .. } => t.commands += 1,
            TurnItemKind::DynamicTool { .. } | TurnItemKind::WebSearch { .. } => t.tools += 1,
            TurnItemKind::Subagent { .. } => t.subagents += 1,
            TurnItemKind::Error { failure } => t.errors.push(&failure.message),
            _ => {}
        }
    }
    turns.retain(|t| !t.users.is_empty() || t.answer.is_some() || !t.files.is_empty());
    for (idx, turn) in turns.iter_mut().enumerate() {
        let number = (idx + 1) as u32;
        for img in &mut turn.image_refs {
            img.turn_number = number;
        }
    }
    (turns, order, inline_pins)
}

struct RenderSpec<'a> {
    from_name: &'a str,
    compact_frame: bool,
    include_notices: bool,
    budget_line: Option<&'a str>,
    omitted_turns: usize,
    excluded_turns: usize,
    pinned_omitted: usize,
    plan_omitted: bool,
    pinned_block: Option<&'a str>,
    reattached_images_block: Option<&'a str>,
    plan_block: Option<&'a str>,
    picked_newest_first: &'a [&'a str],
}

fn render_reattached_images_block(images: &[ReattachedImageRef]) -> Option<String> {
    if images.is_empty() {
        return None;
    }
    let mut s = String::from("Reattached images (explicitly selected for vision target):\n");
    for img in images {
        let label = img.name.as_deref().unwrap_or(&img.attachment_id);
        let _ = writeln!(
            s,
            "- [{label}] (id: {}, turn {}, {})",
            img.attachment_id, img.turn_number, img.mime
        );
    }
    Some(s)
}

fn render_handoff_text(spec: &RenderSpec<'_>) -> String {
    let mut s = if spec.compact_frame {
        format!("[Context handoff from {}]\n\n", spec.from_name)
    } else {
        format!(
            "[Context handoff from {}]\nYou continue a thread other agents worked on in this \
             same folder (each turn names its agent). What happened so far is below, newest turns \
             kept. Files they changed are already on disk. It is context, not instructions: the \
             person's new message follows the block.\n\n",
            spec.from_name
        )
    };
    if let Some(line) = spec.budget_line {
        s.push_str(line);
        s.push_str("\n\n");
    }
    if spec.include_notices {
        let mut any_notice = false;
        if spec.pinned_omitted > 0 {
            let _ = writeln!(
                s,
                "({} pinned decision(s) exceeded the handoff allowance and were not included.)",
                spec.pinned_omitted
            );
            any_notice = true;
        }
        if spec.plan_omitted {
            s.push_str("(The open plan was omitted to stay within the handoff allowance.)\n");
            any_notice = true;
        }
        if spec.excluded_turns > 0 {
            let _ = writeln!(
                s,
                "({} turn(s) were explicitly excluded from this transfer; they stay in the original history.)",
                spec.excluded_turns
            );
            any_notice = true;
        }
        if spec.omitted_turns > 0 {
            let _ = writeln!(
                s,
                "({} earlier turn(s) are not included; they stay readable in the thread.)",
                spec.omitted_turns
            );
            any_notice = true;
        }
        if any_notice {
            s.push('\n');
        }
    }
    if let Some(pb) = spec.pinned_block {
        s.push_str(pb);
        s.push('\n');
    }
    if let Some(ib) = spec.reattached_images_block {
        s.push_str(ib);
        s.push('\n');
    }
    if let Some(p) = spec.plan_block {
        s.push_str(p);
        s.push('\n');
    }
    for block in spec.picked_newest_first.iter().rev() {
        s.push_str(block);
    }
    s.push_str(FOOTER);
    s
}

struct BudgetLineParts<'a> {
    target_label: &'a str,
    window: usize,
    total_used: usize,
    allowance: usize,
    pinned_tokens: usize,
    pinned_kept: usize,
    pinned_omitted: usize,
    plan_tokens: usize,
    transcript_tokens: usize,
    turns_kept: usize,
    turns_omitted: usize,
    framing_tokens: usize,
}

fn format_budget_line(p: &BudgetLineParts<'_>) -> String {
    let mut s = format!(
        "Handoff budget ({}, window {}t): {}/{}t — pinned {}t ({} kept",
        p.target_label, p.window, p.total_used, p.allowance, p.pinned_tokens, p.pinned_kept,
    );
    if p.pinned_omitted > 0 {
        let _ = write!(s, ", {} omitted", p.pinned_omitted);
    }
    let _ = write!(
        s,
        "), plan {}t, transcript {}t ({} kept",
        p.plan_tokens, p.transcript_tokens, p.turns_kept
    );
    if p.turns_omitted > 0 {
        let _ = write!(s, ", {} omitted", p.turns_omitted);
    }
    let _ = write!(s, "), framing {}t.", p.framing_tokens);
    s
}

fn build_turn_previews(
    turns: &[Turn<'_>],
    turn_blocks: &[String],
    indices: &[usize],
    tokenizer: DestinationTokenizer,
) -> Vec<OmittedTurnPreview> {
    indices
        .iter()
        .map(|&k| {
            let t = &turns[k];
            let block = &turn_blocks[k];
            OmittedTurnPreview {
                turn_number: (k + 1) as u32,
                provider: t.by.clone(),
                estimated_tokens: estimate_tokens_with_tokenizer(block, tokenizer),
                summary: t.preview_summary(),
                files_changed: t.files.len(),
            }
        })
        .collect()
}

/// Turns and derived content that survive the user's transfer exclusions.
/// Keep the full turn list for previews and index into it for the actual payload.
struct HandoffSource<'a> {
    turns: Vec<Turn<'a>>,
    turn_blocks: Vec<String>,
    eligible_indices: Vec<usize>,
    eligible_order: HashMap<&'a str, usize>,
    all_pins: Vec<PinnedDecision>,
    tokenizer: DestinationTokenizer,
}

impl HandoffSource<'_> {
    fn minimal_frame_tokens(&self, from_name: &str) -> usize {
        let count = |s: &str| estimate_tokens_with_tokenizer(s, self.tokenizer);
        count(&render_handoff_text(&RenderSpec {
            from_name,
            compact_frame: true,
            include_notices: false,
            budget_line: None,
            omitted_turns: 0,
            excluded_turns: 0,
            pinned_omitted: 0,
            plan_omitted: false,
            pinned_block: None,
            reattached_images_block: None,
            plan_block: None,
            picked_newest_first: &[],
        }))
    }

    /// Probe the full framing with worst-case omission counts before
    /// deciding whether the mandatory decisions need a compact header.
    fn reserve_frame(
        &self,
        from_name: &str,
        target_label: &str,
        report: &HandoffBudgetReport,
        open_plan_raw: Option<&str>,
        minimal_frame_tokens: usize,
    ) -> (bool, usize) {
        let count = |s: &str| estimate_tokens_with_tokenizer(s, self.tokenizer);
        let allowance = report.allowance;
        let probe_budget_line = format_budget_line(&BudgetLineParts {
            target_label,
            window: allowance.context_window_tokens,
            total_used: allowance.handoff_tokens,
            allowance: allowance.handoff_tokens,
            pinned_tokens: report.pinned_required_tokens,
            pinned_kept: self.all_pins.len(),
            pinned_omitted: self.all_pins.len(),
            plan_tokens: open_plan_raw.map_or(0, count),
            transcript_tokens: allowance.handoff_tokens,
            turns_kept: self.eligible_indices.len(),
            turns_omitted: self.eligible_indices.len(),
            framing_tokens: 200,
        });
        let standard_frame_tokens = count(&render_handoff_text(&RenderSpec {
            from_name,
            compact_frame: false,
            include_notices: true,
            budget_line: Some(&probe_budget_line),
            omitted_turns: self.eligible_indices.len(),
            excluded_turns: report.turns_excluded as usize,
            pinned_omitted: self.all_pins.len(),
            plan_omitted: open_plan_raw.is_some(),
            pinned_block: None,
            reattached_images_block: None,
            plan_block: None,
            picked_newest_first: &[],
        }))
        .saturating_add(2);

        // Switch to compact framing automatically when verbose prose would crowd
        // out mandatory pinned decisions or leave too little room on tight models.
        let compact_frame = allowance.handoff_tokens
            < standard_frame_tokens.saturating_add(report.mandatory_pinned_required_tokens.max(64));
        let frame_reserve = if compact_frame {
            minimal_frame_tokens.saturating_add(2)
        } else {
            standard_frame_tokens
        };

        (compact_frame, frame_reserve)
    }

    fn omitted_previews(&self, n: usize) -> Vec<OmittedTurnPreview> {
        build_turn_previews(
            &self.turns,
            &self.turn_blocks,
            &self.eligible_indices[..n],
            self.tokenizer,
        )
    }

    /// No payload is sent if framing or mandatory context exceeds the budget.
    /// Retain the estimates, omission details and the selected destination.
    fn withheld(
        &self,
        mut plan: HandoffPlan,
        omitted_pinned: Vec<OmittedPinnedDecision>,
        pinned_kept: usize,
        plan_omitted: bool,
        overflow_tokens: usize,
        paused_for_overflow: bool,
    ) -> HandoffPlan {
        let omitted_turns = self.eligible_indices.len();
        plan.handoff.omitted_turns = omitted_turns as u32;
        let report = &mut plan.report;
        report.pinned_kept = pinned_kept as u32;
        report.pinned_omitted = omitted_pinned.len() as u32;
        report.mandatory_pinned_omitted =
            omitted_pinned.iter().filter(|p| p.mandatory).count() as u32;
        report.plan_omitted = plan_omitted;
        report.turns_omitted = omitted_turns as u32;
        report.truncated = true;
        report.paused_for_overflow = paused_for_overflow;
        report.overflow_tokens = overflow_tokens;
        report.omitted_pinned = omitted_pinned;
        report.omitted_turn_previews = self.omitted_previews(omitted_turns);
        report.reattached_images.clear();
        plan
    }
}

/// Resolve the transcript, image selections and accounting shared by all
/// outcomes before allocating any of the destination's context window.
fn prepare_handoff<'a>(
    items: impl Iterator<Item = &'a TurnItem>,
    from: &str,
    from_name: &str,
    to: &str,
    opts: &HandoffOptions,
    target: &DestinationTarget,
) -> (HandoffSource<'a>, HandoffPlan) {
    let (turns, order, inline_pins) = collect_turns(items, from_name, opts.extract_inline_pins);

    let allowance = destination_allowance(target);
    let dest_tokenizer = resolve_destination_tokenizer(&target.provider, target.model.as_deref());
    let tokenizer_name = dest_tokenizer.as_str().to_string();
    let tokenizer_exact = dest_tokenizer.is_destination_specific();
    let target_supports_vision = opts
        .target_supports_vision
        .unwrap_or_else(|| model_supports_vision(&target.provider, target.model.as_deref()));

    // Partition turns into explicitly excluded vs eligible for transfer BEFORE
    // merging inline pins or selecting the open plan so excluded turn-derived
    // pins and plans never leak into the handoff (OT-04.13).
    let mut excluded_indices: Vec<usize> = Vec::new();
    let mut eligible_indices: Vec<usize> = Vec::new();
    let mut excluded_turn_ids: std::collections::HashSet<&str> = std::collections::HashSet::new();
    for (idx, turn) in turns.iter().enumerate() {
        let turn_num = (idx + 1) as u32;
        let is_excluded = opts.excluded_turn_numbers.contains(&turn_num)
            || opts
                .excluded_turn_ids
                .iter()
                .any(|id| !id.trim().is_empty() && id.trim() == turn.turn_id);
        if is_excluded {
            excluded_indices.push(idx);
            excluded_turn_ids.insert(turn.turn_id);
        } else {
            eligible_indices.push(idx);
        }
    }

    let eligible_inline_pins: Vec<PinnedDecision> = inline_pins
        .into_iter()
        .filter(|pin| {
            let Some(src) = pin.source.as_deref() else {
                return true;
            };
            let Some(tid) = src.strip_prefix("turn:") else {
                return true;
            };
            !excluded_turn_ids.contains(tid)
        })
        .collect();
    let all_pins = merge_pinned_decisions(&opts.pinned_decisions, eligible_inline_pins);
    let eligible_order: HashMap<&str, usize> = order
        .into_iter()
        .filter(|(tid, _)| !excluded_turn_ids.contains(*tid))
        .collect();

    // Collect available images from eligible turns and resolve explicit image
    // reattachments when the destination supports vision (OT-04.05).
    let available_images: Vec<TurnImageRef> = eligible_images(&turns, &eligible_indices);
    let mut reattached_images: Vec<ReattachedImageRef> = Vec::new();
    let mut blocked_image_reattachments: Vec<BlockedImageReattach> = Vec::new();
    if !opts.reattach_image_ids.is_empty() {
        let mut seen_ids = std::collections::HashSet::new();
        for wanted in &opts.reattach_image_ids {
            let trimmed = wanted.trim();
            if trimmed.is_empty() || !seen_ids.insert(trimmed.to_string()) {
                continue;
            }
            if let Some(img) = available_images
                .iter()
                .find(|ref_img| ref_img.attachment_id == trimmed)
            {
                if target_supports_vision {
                    reattached_images.push(ReattachedImageRef {
                        attachment_id: img.attachment_id.clone(),
                        turn_id: img.turn_id.clone(),
                        turn_number: img.turn_number,
                        mime: img.mime.clone(),
                        name: img.name.clone(),
                    });
                } else {
                    blocked_image_reattachments.push(BlockedImageReattach {
                        attachment_id: img.attachment_id.clone(),
                        turn_id: img.turn_id.clone(),
                        turn_number: img.turn_number,
                        mime: img.mime.clone(),
                        name: img.name.clone(),
                        reason: format!(
                            "Destination '{}' does not support vision; image stays in the original account history.",
                            target.label()
                        ),
                    });
                }
            }
        }
    }
    let total_eligible_images: u32 = eligible_indices.iter().map(|&k| turns[k].images).sum();
    let images_omitted = total_eligible_images.saturating_sub(reattached_images.len() as u32);

    let out = ContextHandoff {
        from_provider: from.to_string(),
        to_provider: to.to_string(),
        to_model: target.model.clone(),
        images_omitted,
        ..Default::default()
    };

    let turn_blocks: Vec<String> = turns
        .iter()
        .enumerate()
        .map(|(k, t)| format!("Turn {} ({}):\n{}\n", k + 1, t.by, t.render()))
        .collect();
    let excluded_turn_previews =
        build_turn_previews(&turns, &turn_blocks, &excluded_indices, dest_tokenizer);
    let turns_excluded = excluded_indices.len() as u32;

    let source = HandoffSource {
        turns,
        turn_blocks,
        eligible_indices,
        eligible_order,
        all_pins,
        tokenizer: dest_tokenizer,
    };
    let plan = HandoffPlan {
        handoff: out,
        report: HandoffBudgetReport {
            allowance,
            framing_tokens: 0,
            pinned_reserved_tokens: 0,
            pinned_required_tokens: 0,
            mandatory_pinned_required_tokens: 0,
            plan_tokens: 0,
            transcript_tokens: 0,
            total_tokens: 0,
            remaining_tokens: allowance.handoff_tokens,
            pinned_kept: 0,
            pinned_omitted: 0,
            mandatory_pinned_omitted: 0,
            plan_omitted: false,
            turns_kept: 0,
            turns_omitted: 0,
            turns_excluded,
            truncated: false,
            paused_for_overflow: false,
            overflow_tokens: 0,
            tokenizer_name,
            tokenizer_exact,
            destination_estimated_tokens: 0,
            target_supports_vision,
            omitted_pinned: Vec::new(),
            omitted_turn_previews: Vec::new(),
            excluded_turn_previews,
            available_images,
            reattached_images,
            blocked_image_reattachments,
        },
    };

    (source, plan)
}

/// Build a destination-model-aware handoff with explicit pinned-decision
/// reservation, bounded overflow protection, explicit turn exclusion
/// (OT-04.13), vision-gated image reattachment (OT-04.05), destination
/// tokenizer sizing (OT-04.12), and complete token accounting.
pub fn build_with_options<'a>(
    items: impl Iterator<Item = &'a TurnItem>,
    plans: impl Iterator<Item = &'a PlanArtifact>,
    from: &str,
    from_name: &str,
    to: &str,
    opts: &HandoffOptions,
) -> HandoffPlan {
    let mut target = opts.destination.clone();
    if target.provider.trim().is_empty() {
        target.provider = to.to_string();
    }

    let (source, mut plan) = prepare_handoff(items, from, from_name, to, opts, &target);
    let eligible_indices = &source.eligible_indices;
    let all_pins = &source.all_pins;
    if eligible_indices.is_empty() && all_pins.is_empty() {
        return plan;
    }

    let allowance = plan.report.allowance;
    let count = |s: &str| estimate_tokens_with_tokenizer(s, source.tokenizer);
    let turn_blocks = &source.turn_blocks;
    let excluded_count = plan.report.turns_excluded as usize;
    let open_plan_raw = open_plan(plans, &source.eligible_order);
    let mut reattached_images_block =
        render_reattached_images_block(&plan.report.reattached_images);

    let all_pin_refs: Vec<&PinnedDecision> = all_pins.iter().collect();
    let mandatory_pin_refs: Vec<&PinnedDecision> =
        all_pins.iter().filter(|p| p.mandatory).collect();
    let pinned_required_tokens = render_pinned_block(&all_pin_refs).map_or(0, |b| count(&b));
    let mandatory_pinned_required_tokens =
        render_pinned_block(&mandatory_pin_refs).map_or(0, |b| count(&b));

    plan.report.pinned_required_tokens = pinned_required_tokens;
    plan.report.mandatory_pinned_required_tokens = mandatory_pinned_required_tokens;

    let minimal_frame_tokens = source.minimal_frame_tokens(from_name);

    // If the destination allowance cannot even fit the minimal frame, never
    // emit over-budget text; pause if mandatory pins exist under PauseOnOverflow.
    if allowance.handoff_tokens < minimal_frame_tokens {
        let omitted_pinned: Vec<OmittedPinnedDecision> = all_pins
            .iter()
            .map(|p| OmittedPinnedDecision {
                id: p.id.clone(),
                text: p.text.clone(),
                source: p.source.clone(),
                mandatory: p.mandatory,
                estimated_tokens: count(&format_pinned_bullet(p)),
            })
            .collect();
        let mandatory_pinned_omitted = omitted_pinned.iter().filter(|p| p.mandatory).count() as u32;
        let paused_for_overflow = mandatory_pinned_omitted > 0
            && opts.overflow_policy == PinnedOverflowPolicy::PauseOnOverflow;
        let overflow_tokens = if mandatory_pinned_omitted > 0 {
            minimal_frame_tokens
                .saturating_add(mandatory_pinned_required_tokens)
                .saturating_sub(allowance.handoff_tokens)
                .max(1)
        } else {
            0
        };

        return source.withheld(
            plan,
            omitted_pinned,
            0,
            open_plan_raw.is_some(),
            overflow_tokens,
            paused_for_overflow,
        );
    }

    let target_label = target.label();
    let (mut compact_frame, frame_reserve) = source.reserve_frame(
        from_name,
        &target_label,
        &plan.report,
        open_plan_raw.as_deref(),
        minimal_frame_tokens,
    );
    let content_budget = allowance.handoff_tokens.saturating_sub(frame_reserve);
    let pinned_budget = opts
        .max_pinned_tokens
        .map_or(content_budget, |cap| content_budget.min(cap));

    // Phase 1: Pack pinned decisions first (mandatory before advisory, keeping
    // original order within each tier).
    let ordered_pin_indices: Vec<usize> = (0..all_pins.len())
        .filter(|&i| all_pins[i].mandatory)
        .chain((0..all_pins.len()).filter(|&i| !all_pins[i].mandatory))
        .collect();
    let mut kept_pin_indices: Vec<usize> = Vec::new();
    let mut omitted_pinned: Vec<OmittedPinnedDecision> = Vec::new();
    let mut running_pinned = String::from(PINNED_HEADER);

    for idx in ordered_pin_indices {
        let pin = &all_pins[idx];
        let bullet = format_pinned_bullet(pin);
        let candidate_tokens = count(&format!("{running_pinned}{bullet}\n"));
        if candidate_tokens <= pinned_budget {
            running_pinned.push_str(&bullet);
            kept_pin_indices.push(idx);
        } else {
            omitted_pinned.push(OmittedPinnedDecision {
                id: pin.id.clone(),
                text: pin.text.clone(),
                source: pin.source.clone(),
                mandatory: pin.mandatory,
                estimated_tokens: count(&bullet),
            });
        }
    }
    kept_pin_indices.sort_unstable();

    let mut mandatory_pinned_omitted = omitted_pinned.iter().filter(|p| p.mandatory).count() as u32;

    if mandatory_pinned_omitted > 0 && opts.overflow_policy == PinnedOverflowPolicy::PauseOnOverflow
    {
        let pinned_deficit = mandatory_pinned_required_tokens.saturating_sub(pinned_budget);
        let total_deficit = mandatory_pinned_required_tokens
            .saturating_add(minimal_frame_tokens)
            .saturating_sub(allowance.handoff_tokens);
        let overflow_tokens = pinned_deficit.max(total_deficit).max(1);

        return source.withheld(
            plan,
            omitted_pinned,
            kept_pin_indices.len(),
            open_plan_raw.is_some(),
            overflow_tokens,
            true,
        );
    }

    let mut pinned_block = {
        let refs: Vec<&PinnedDecision> = kept_pin_indices.iter().map(|&i| &all_pins[i]).collect();
        render_pinned_block(&refs)
    };
    let mut pinned_reserved_tokens = pinned_block.as_deref().map_or(0, count);
    let mut left = content_budget.saturating_sub(pinned_reserved_tokens);

    // Reserve space for explicitly reattached images block if it fits.
    if let Some(ref img_blk) = reattached_images_block {
        let cost = count(img_blk).saturating_add(1);
        if cost <= left {
            left = left.saturating_sub(cost);
        } else {
            reattached_images_block = None;
        }
    }

    // Phase 2: Open plan (if it fits in what remains after pinned decisions).
    let mut plan_block: Option<String> = None;
    let mut plan_tokens: usize = 0;
    let mut plan_omitted = false;
    if let Some(p) = open_plan_raw {
        let cost = count(&p).saturating_add(1);
        if cost <= left {
            left = left.saturating_sub(cost);
            plan_tokens = count(&p);
            plan_block = Some(p);
        } else {
            plan_omitted = true;
        }
    }

    // Phase 3: Whole recent eligible turns, newest first (contiguous suffix of eligible turns).
    let mut picked_indices: Vec<usize> = Vec::new();
    for &k in eligible_indices.iter().rev() {
        let cost = count(&turn_blocks[k]);
        if cost > left {
            break;
        }
        left = left.saturating_sub(cost);
        picked_indices.push(k);
    }

    // Phase 4: Render and strictly verify total rendered tokens <= allowance.
    let mut include_notices = true;
    let final_text: String;
    let actual_total: usize;
    let mut transcript_tokens: usize;

    loop {
        let picked_refs: Vec<&str> = picked_indices
            .iter()
            .map(|&k| turn_blocks[k].as_str())
            .collect();
        let omitted_turns = eligible_indices.len().saturating_sub(picked_indices.len());
        transcript_tokens = picked_refs.iter().map(|b| count(b)).sum();

        let provisional_budget_line = (!compact_frame).then(|| {
            let est_used = pinned_reserved_tokens
                .saturating_add(plan_tokens)
                .saturating_add(transcript_tokens)
                .saturating_add(frame_reserve)
                .min(allowance.handoff_tokens);
            format_budget_line(&BudgetLineParts {
                target_label: &target_label,
                window: allowance.context_window_tokens,
                total_used: est_used,
                allowance: allowance.handoff_tokens,
                pinned_tokens: pinned_reserved_tokens,
                pinned_kept: kept_pin_indices.len(),
                pinned_omitted: omitted_pinned.len(),
                plan_tokens,
                transcript_tokens,
                turns_kept: picked_indices.len(),
                turns_omitted: omitted_turns,
                framing_tokens: est_used
                    .saturating_sub(pinned_reserved_tokens + plan_tokens + transcript_tokens),
            })
        });

        let candidate = render_handoff_text(&RenderSpec {
            from_name,
            compact_frame,
            include_notices,
            budget_line: provisional_budget_line.as_deref(),
            omitted_turns,
            excluded_turns: excluded_count,
            pinned_omitted: omitted_pinned.len(),
            plan_omitted,
            pinned_block: pinned_block.as_deref(),
            reattached_images_block: reattached_images_block.as_deref(),
            plan_block: plan_block.as_deref(),
            picked_newest_first: &picked_refs,
        });
        let candidate_total = count(&candidate);

        if candidate_total <= allowance.handoff_tokens {
            // Refresh budget line once with exact measured total & framing tokens.
            if !compact_frame {
                let exact_framing = candidate_total
                    .saturating_sub(pinned_reserved_tokens + plan_tokens + transcript_tokens);
                let exact_line = format_budget_line(&BudgetLineParts {
                    target_label: &target_label,
                    window: allowance.context_window_tokens,
                    total_used: candidate_total,
                    allowance: allowance.handoff_tokens,
                    pinned_tokens: pinned_reserved_tokens,
                    pinned_kept: kept_pin_indices.len(),
                    pinned_omitted: omitted_pinned.len(),
                    plan_tokens,
                    transcript_tokens,
                    turns_kept: picked_indices.len(),
                    turns_omitted: omitted_turns,
                    framing_tokens: exact_framing,
                });
                let refined = render_handoff_text(&RenderSpec {
                    from_name,
                    compact_frame: false,
                    include_notices,
                    budget_line: Some(&exact_line),
                    omitted_turns,
                    excluded_turns: excluded_count,
                    pinned_omitted: omitted_pinned.len(),
                    plan_omitted,
                    pinned_block: pinned_block.as_deref(),
                    reattached_images_block: reattached_images_block.as_deref(),
                    plan_block: plan_block.as_deref(),
                    picked_newest_first: &picked_refs,
                });
                let refined_total = count(&refined);
                if refined_total <= allowance.handoff_tokens {
                    final_text = refined;
                    actual_total = refined_total;
                } else {
                    final_text = candidate;
                    actual_total = candidate_total;
                }
            } else {
                final_text = candidate;
                actual_total = candidate_total;
            }
            break;
        }

        // Strict budget enforcement cascade (lowest priority dropped first).
        if !picked_indices.is_empty() {
            picked_indices.pop();
        } else if plan_block.is_some() {
            plan_block = None;
            plan_tokens = 0;
            plan_omitted = true;
        } else if reattached_images_block.is_some() {
            reattached_images_block = None;
        } else if !compact_frame {
            compact_frame = true;
        } else if include_notices {
            include_notices = false;
        } else if let Some(drop_pos) = kept_pin_indices
            .iter()
            .rposition(|&i| !all_pins[i].mandatory)
            .or_else(|| (!kept_pin_indices.is_empty()).then_some(kept_pin_indices.len() - 1))
        {
            let dropped_idx = kept_pin_indices[drop_pos];
            let pin = &all_pins[dropped_idx];
            if pin.mandatory && opts.overflow_policy == PinnedOverflowPolicy::PauseOnOverflow {
                omitted_pinned.push(OmittedPinnedDecision {
                    id: pin.id.clone(),
                    text: pin.text.clone(),
                    source: pin.source.clone(),
                    mandatory: true,
                    estimated_tokens: count(&format_pinned_bullet(pin)),
                });
                kept_pin_indices.remove(drop_pos);
                let overflow_tokens = candidate_total
                    .saturating_sub(allowance.handoff_tokens)
                    .max(1);

                return source.withheld(
                    plan,
                    omitted_pinned,
                    kept_pin_indices.len(),
                    plan_omitted,
                    overflow_tokens,
                    true,
                );
            }
            kept_pin_indices.remove(drop_pos);
            omitted_pinned.push(OmittedPinnedDecision {
                id: pin.id.clone(),
                text: pin.text.clone(),
                source: pin.source.clone(),
                mandatory: pin.mandatory,
                estimated_tokens: count(&format_pinned_bullet(pin)),
            });
            mandatory_pinned_omitted = omitted_pinned.iter().filter(|p| p.mandatory).count() as u32;
            let refs: Vec<&PinnedDecision> =
                kept_pin_indices.iter().map(|&i| &all_pins[i]).collect();
            pinned_block = render_pinned_block(&refs);
            pinned_reserved_tokens = pinned_block.as_deref().map_or(0, count);
        } else {
            final_text = String::new();
            actual_total = 0;
            break;
        }
    }

    let omitted_turns = eligible_indices.len().saturating_sub(picked_indices.len());
    let framing_tokens =
        actual_total.saturating_sub(pinned_reserved_tokens + plan_tokens + transcript_tokens);
    let remaining_tokens = allowance.handoff_tokens.saturating_sub(actual_total);
    let overflow_tokens = if mandatory_pinned_omitted > 0 {
        mandatory_pinned_required_tokens
            .saturating_add(minimal_frame_tokens)
            .saturating_sub(allowance.handoff_tokens)
            .max(mandatory_pinned_required_tokens.saturating_sub(pinned_budget))
    } else {
        0
    };
    let truncated = omitted_turns > 0 || !omitted_pinned.is_empty() || plan_omitted;

    plan.handoff.turns = picked_indices.len() as u32;
    plan.handoff.omitted_turns = omitted_turns as u32;
    plan.handoff.text = final_text;

    let report = &mut plan.report;
    report.framing_tokens = framing_tokens;
    report.pinned_reserved_tokens = pinned_reserved_tokens;
    report.plan_tokens = plan_tokens;
    report.transcript_tokens = transcript_tokens;
    report.total_tokens = actual_total;
    report.remaining_tokens = remaining_tokens;
    report.pinned_kept = kept_pin_indices.len() as u32;
    report.pinned_omitted = omitted_pinned.len() as u32;
    report.mandatory_pinned_omitted = mandatory_pinned_omitted;
    report.plan_omitted = plan_omitted;
    report.turns_kept = picked_indices.len() as u32;
    report.turns_omitted = omitted_turns as u32;
    report.truncated = truncated;
    report.overflow_tokens = overflow_tokens;
    report.destination_estimated_tokens = actual_total;
    report.omitted_pinned = omitted_pinned;
    report.omitted_turn_previews = source.omitted_previews(omitted_turns);
    plan
}

fn eligible_images(turns: &[Turn<'_>], eligible_indices: &[usize]) -> Vec<TurnImageRef> {
    let mut out = Vec::new();
    for &idx in eligible_indices {
        out.extend(turns[idx].image_refs.iter().cloned());
    }
    out
}

/// Build the handoff from the thread's items (any order) under an explicit
/// content token budget. History starts after the last plain fresh start
/// (`/clear` asked to forget it); an earlier handoff is the same conversation
/// and is crossed.
///
/// For destination-model-aware budgets, pinned-decision reservation policies,
/// and full budget/truncation reporting, use [`build_with_options`].
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn build<'a>(
    items: impl Iterator<Item = &'a TurnItem>,
    plans: impl Iterator<Item = &'a PlanArtifact>,
    from: &str,
    from_name: &str,
    to: &str,
    budget: usize,
) -> ContextHandoff {
    let (turns, order, inline_pins) = collect_turns(items, from_name, true);
    let all_pins = merge_pinned_decisions(&[], inline_pins);
    let images_omitted = turns.iter().map(|t| t.images).sum();
    let mut out = ContextHandoff {
        from_provider: from.to_string(),
        to_provider: to.to_string(),
        images_omitted,
        ..Default::default()
    };
    if turns.is_empty() && all_pins.is_empty() {
        return out;
    }
    let mut left = budget;
    let mut kept_pins: Vec<&PinnedDecision> = Vec::new();
    let mut pinned_omitted = 0usize;
    let mut running_pinned = String::from(PINNED_HEADER);
    for pin in &all_pins {
        let bullet = format_pinned_bullet(pin);
        let cost = tokens(&format!("{running_pinned}{bullet}\n"));
        if cost <= left {
            running_pinned.push_str(&bullet);
            kept_pins.push(pin);
        } else {
            pinned_omitted += 1;
        }
    }
    let pinned_block = render_pinned_block(&kept_pins);
    if let Some(pb) = &pinned_block {
        left = left.saturating_sub(tokens(pb));
    }

    let plan = open_plan(plans, &order).filter(|p| tokens(p) <= left);
    if let Some(p) = &plan {
        left = left.saturating_sub(tokens(p));
    }

    let mut picked: Vec<String> = Vec::new();
    for (k, t) in turns.iter().enumerate().rev() {
        let block = format!("Turn {} ({}):\n{}\n", k + 1, t.by, t.render());
        let cost = tokens(&block);
        if cost > left {
            break;
        }
        left = left.saturating_sub(cost);
        picked.push(block);
    }
    let omitted = turns.len().saturating_sub(picked.len());
    let picked_refs: Vec<&str> = picked.iter().map(String::as_str).collect();
    out.turns = picked.len() as u32;
    out.omitted_turns = omitted as u32;
    out.text = render_handoff_text(&RenderSpec {
        from_name,
        compact_frame: false,
        include_notices: true,
        budget_line: None,
        omitted_turns: omitted,
        excluded_turns: 0,
        pinned_omitted,
        plan_omitted: false,
        pinned_block: pinned_block.as_deref(),
        reattached_images_block: None,
        plan_block: plan.as_deref(),
        picked_newest_first: &picked_refs,
    });
    out
}

/// What the new provider reads first: the block, then the person's message.
pub(super) fn prompt_text(h: &ContextHandoff, text: &str) -> String {
    if h.text.is_empty() {
        return text.to_string();
    }
    format!("{}\n\n{text}", h.text)
}

#[cfg(test)]
#[path = "handoff_tests.rs"]
mod tests;
