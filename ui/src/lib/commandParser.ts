// Deterministic natural-language parser for the ⌘K orchestrator box.
//
// Common intents — "open 2 claude sessions", "spawn a codex", "broadcast run
// the tests", "tell everyone to stop" — are recognized INSTANTLY with no LLM.
// Ported from loom's commandInterpreter: tolerant of filler words, number
// words, provider aliases, typos, and trailing nouns. Returns an ActionPlan
// directly (the same shape the AI planner produces) or null when it can't be
// sure — the caller then falls back to the AI planner if enabled.

import type { Action, ActionPlan } from './api/types';

const NUMBER_WORDS: Record<string, number> = {
  a: 1, an: 1, one: 1, two: 2, three: 3, four: 4, five: 5,
  six: 6, seven: 7, eight: 8, nine: 9, ten: 10,
  couple: 2, pair: 2, few: 3, several: 3,
};

// token → canonical provider id (must match the daemon's provider names)
const PROVIDER_ALIASES: Record<string, string> = {
  claude: 'claude', anthropic: 'claude',
  codex: 'codex', gpt: 'codex', gpt5: 'codex', 'gpt-5': 'codex', openai: 'codex', chatgpt: 'codex',
  agy: 'agy', antigravity: 'agy', gemini: 'agy', google: 'agy',
  shell: 'shell', terminal: 'shell', bash: 'shell', zsh: 'shell',
};
const PROVIDER_TOKENS = Object.keys(PROVIDER_ALIASES).sort((a, b) => b.length - a.length);

function editDistance(a: string, b: string): number {
  const m = a.length, n = b.length;
  if (Math.abs(m - n) > 2) return 99;
  const dp: number[] = Array.from({ length: n + 1 }, (_, i) => i);
  for (let i = 1; i <= m; i++) {
    let prev = dp[0];
    dp[0] = i;
    for (let j = 1; j <= n; j++) {
      const tmp = dp[j];
      dp[j] = a[i - 1] === b[j - 1] ? prev : 1 + Math.min(prev, dp[j], dp[j - 1]);
      prev = tmp;
    }
  }
  return dp[n];
}

// Common words that must never fuzzy-match a provider (they appear in spawn
// phrases and previously mis-resolved, e.g. "sessions" → codex).
const STOPWORDS = new Set([
  'session', 'sessions', 'terminal', 'terminals', 'pane', 'panes', 'agent',
  'agents', 'window', 'windows', 'tab', 'tabs', 'new', 'open', 'please',
]);

/** Map a token to a canonical provider, tolerating typos (clude, codx, …).
 *  `extra` is the LIVE registry names (from `auth.meta.providers`), so CUSTOM
 *  providers (e.g. `grok`) resolve in the deterministic ⌘K fast-path — an exact
 *  match on a registry name always wins over the built-in fuzzy aliases. */
export function resolveProvider(tok: string, extra?: string[]): string | null {
  if (extra) {
    for (const name of extra) {
      if (tok === name.toLowerCase()) return name;
    }
  }
  if (Object.hasOwn(PROVIDER_ALIASES, tok)) return PROVIDER_ALIASES[tok];
  if (tok.length < 4 || STOPWORDS.has(tok)) return null;
  // Tight fuzzy threshold (edit distance ≤ 1) so only real typos match —
  // unrelated nouns of similar length no longer resolve to a provider.
  let best: string | null = null;
  let bestDist = 2;
  for (const alias of PROVIDER_TOKENS) {
    if (alias.length < 4) continue;
    const d = editDistance(tok, alias);
    if (d < bestDist) {
      bestDist = d;
      best = PROVIDER_ALIASES[alias];
    }
  }
  // Custom registry names also get typo tolerance (≤1), after the built-ins.
  if (extra) {
    for (const name of extra) {
      const lower = name.toLowerCase();
      if (lower.length < 4 || Object.hasOwn(PROVIDER_ALIASES, lower)) continue;
      const d = editDistance(tok, lower);
      if (d < bestDist) {
        bestDist = d;
        best = name;
      }
    }
  }
  return best;
}

const SPAWN_VERBS =
  /\b(open|spawn|launch|start|create|boot|add|fire up|spin up|give me|i want|i need|make|run)\b/;
const SEND_VERB = /\b(?:broadcast|tell|send|ask|say|message|msg|prompt|relay|whisper)\b/;
const BROADCAST = /^(?:please\s+)?(?:broadcast|tell|send|ask|say|message|prompt)\s+(?:to\s+)?(?:all(?:\s+of\s+them)?|everyone|every\s+one|everybody|them|each)(?::\s*|\s+(?:to\s+)?)([\s\S]+)$/i;

function wordToCount(tok: string): number | null {
  if (/^\d+$/.test(tok)) return parseInt(tok, 10);
  if (Object.hasOwn(NUMBER_WORDS, tok)) return NUMBER_WORDS[tok];
  return null;
}

function normalize(s: string): string {
  return s.toLowerCase().replace(/\s+/g, ' ').trim();
}

/** Scan for "<count> <provider>" pairs anywhere in the text. `extra` = live
 *  registry names so custom providers are recognized. */
function extractSpawnItems(text: string, extra?: string[]): { provider: string; count: number }[] {
  const items: { provider: string; count: number }[] = [];
  const tokens = text.split(/[\s,]+/).filter(Boolean);
  for (let i = 0; i < tokens.length; i++) {
    const provider = resolveProvider(tokens[i].replace(/[^a-z0-9-]/g, ''), extra);
    if (!provider) continue;
    // Look back a few tokens for a count (skipping "new"/articles).
    let count = 1;
    for (let k = i - 1; k >= Math.max(0, i - 3); k--) {
      const t = tokens[k].replace(/[^a-z0-9]/g, '');
      if (t === 'new' || t === '') continue;
      const c = wordToCount(t);
      if (c !== null) {
        count = c;
        break;
      }
      if (resolveProvider(t, extra)) break; // hit another provider — stop
    }
    items.push({ provider, count });
  }
  // Merge duplicate providers.
  const merged = new Map<string, number>();
  for (const it of items) merged.set(it.provider, (merged.get(it.provider) ?? 0) + it.count);
  return [...merged.entries()].map(([provider, count]) => ({ provider, count }));
}

/**
 * Parse `input` into an ActionPlan deterministically, or return null when the
 * intent is unclear (caller may fall back to the AI planner).
 */
export function parseCommand(input: string, extra?: string[]): ActionPlan | null {
  const text = normalize(input);
  if (text === '' || START_CLOSE.test(text)) return null;

  // A message body may itself contain a command or "all". Only an
  // explicit audience immediately after the verb authorizes a broadcast.
  if (SEND_VERB.test(text)) {
    const message = input.trim().match(BROADCAST)?.[1].trim();
    return message ? [{ action: 'broadcast', text: message }] : null;
  }

  // Never run the command embedded in an unresolved address or negation.
  if (text.startsWith('@') || text.includes(':') || /\b(?:not|never|don['’]?t|without|except)\b/.test(text)) return null;
  const hasSpawn = SPAWN_VERBS.test(text);
  const items = extractSpawnItems(text, extra);

  // Spawn: a verb + at least one provider, OR a provider with an explicit count.
  if (items.length > 0 && (hasSpawn || items.some((i) => i.count > 1))) {
    // Reflect otto-orchestrator's validate_plan limits. Leave a request we
    // cannot execute as written to the planner and its confirmation step.
    if (/(?:^|[\s,])[-−]\d|\d\.\d/.test(text) || items.some(i => i.count > 8)) return null;
    const actions: Action[] = items
      .filter((i) => i.count > 0 && i.provider)
      .map((i) => ({ action: 'spawn_sessions', provider: i.provider, count: i.count }));
    if (actions.length > 0) return actions.length <= 10 ? actions : null;
  }

  return null;
}

// ── Close sessions by on-screen position ─────────────────────────────────────

const SESSION_NOUN =
  /\b(session|sessions|pane|panes|tab|tabs|terminal|terminals|window|windows|agent|agents)\b/;
const PERMANENT_VERBS = /\b(kill|delete|destroy)\b/;
const PLACE_WORDS = /\b(place|places|position|positions|slot|slots|number|no)\b/;

export interface CloseRequest {
  /** 1-based positions (in the current layout, or — when `provider` is set —
   *  among that provider's open sessions). Empty when `all`. */
  positions: number[];
  /** Close every (matching) session. */
  all: boolean;
  /** Permanently delete (kill) instead of archive (recoverable). */
  permanent: boolean;
  /** Restrict the close to one provider, e.g. "close all claude sessions" or
   *  "close claude session 1". Undefined = any provider. */
  provider?: string;
}

// A close command is an imperative that STARTS with a close verb (optionally
// "please"/"pls"/"kindly" first). Anchoring at the start keeps a name-addressed
// relay like "ronaldo: stop the build" from being mistaken for a close command.
const START_CLOSE =
  /^\s*(?:please|pls|kindly)?\s*(?:close|kill|delete|destroy|end|stop|terminate|quit|remove|exit|shut(?:\s*down)?)\b/;

/** True when `input` reads as a close command (starts with a close verb). */
export function startsWithCloseVerb(input: string): boolean {
  return START_CLOSE.test(normalize(input));
}

export function closeTarget(input: string): string {
  return normalize(input).replace(START_CLOSE, '').trim();
}

/** The first provider named anywhere in `input` (claude/codex/agy/shell, with
 *  alias + typo tolerance), or undefined. */
export function firstProvider(input: string, extra?: string[]): string | undefined {
  for (const tok of normalize(input).split(/[\s,]+/)) {
    const p = resolveProvider(tok.replace(/[^a-z0-9-]/g, ''), extra);
    if (p) return p;
  }
  return undefined;
}

/** Collect 1-based positions from text: standalone numbers + ranges ("1-3"). */
function extractPositions(text: string, extra?: string[]): number[] | null {
  // A provider can itself contain digits (gpt-5, a custom tool2). Skip the
  // whole provider token before scanning for positions.
  const withoutProviders = text.replace(/[^\s,]+/g, token => {
    if (!/\d/.test(token) || !/[a-z]/.test(token)) return token;
    const name = token.replace(/[^a-z0-9-]/g, '');
    return Object.hasOwn(PROVIDER_ALIASES, name) || extra?.some(p => p.toLowerCase() === name) ? '' : token;
  });
  // Only interpret a number word as an index after the noun. “Close two
  // sessions” is ambiguous, while “close session two” names a position.
  const words = /\b(one|two|three|four|five|six|seven|eight|nine|ten)\b/g;
  const noun = withoutProviders.search(SESSION_NOUN);
  const firstWord = withoutProviders.search(words);
  if (firstWord >= 0 && (noun < 0 || firstWord < noun)) return null;
  if (noun >= 0 && /\d/.test(withoutProviders.slice(0, noun))) return null;
  const targets = withoutProviders.replace(words, word => String(NUMBER_WORDS[word])).replace(/#(?=\d)/g, '');
  const out = new Set<number>();
  const positions = /(\d+)(?:\s*(?:-|–|—|to|through|thru)\s*(\d+))?/g;
  // Reject the whole selection on invalid input. An empty list would mean
  // ALL sessions of a provider, and a partial list can target the wrong one.
  if (/\d\.\d/.test(targets) || /[-−–—]|\b(?:to|through|thru)\b/.test(
    targets.replace(positions, '').replace(/\b[a-z]+(?:-[a-z]+)+\b/g, ''),
  )) return null;
  for (const m of targets.matchAll(positions)) {
    const a = Number(m[1]);
    const b = Number(m[2] ?? m[1]);
    if (a < 1 || b < a || b > 64) return null;
    for (let i = a; i <= b; i++) out.add(i);
  }
  return [...out].sort((a, b) => a - b);
}

/**
 * Parse a "close sessions by position" request — e.g. "close sessions 1,2",
 * "kill pane 3", "close sessions 1-3", "close all sessions". Positions are the
 * sessions' on-screen places (place 1, place 2, …), resolved by the caller against
 * the current layout. Returns null when it isn't clearly a close request, so the
 * caller falls through to spawn/broadcast/AI.
 */
export function parseClose(input: string, extra?: string[]): CloseRequest | null {
  const text = normalize(input);
  // Only treat as a close command when it STARTS with a close verb — otherwise a
  // relayed message that merely contains "stop"/"close" would be hijacked.
  if (!START_CLOSE.test(text)) return null;
  // Exclusions cannot be represented by the deterministic close request.
  if (/\b(except|excluding|exclude|but|not|skip|other than)\b/.test(text)) return null;
  const hasNoun = SESSION_NOUN.test(text);
  const permanent = PERMANENT_VERBS.test(text);
  const provider = firstProvider(text, extra);
  const isAll = /\b(all|every|everything|everyone)\b/.test(text);
  const positions = extractPositions(text, extra);
  if (!positions || (isAll && positions.length)) return null;
  // A structured close cannot represent extra qualifiers ("idle",
  // "named …"), unknown indices or multiple different providers. Never
  // drop them and turn a restricted request into a provider-wide close.
  for (const part of closeTarget(text).split(/[\s,]+/)) {
    const word = part.replace(/[.!?]+$/, '');
    if (!word || /^(?:the|of|and|&|all|every|everything|everyone|please|to|through|thru|[-–—])$/.test(word)) continue;
    if (/^(?:#?\d+(?:[-–—]#?\d+)?|one|two|three|four|five|six|seven|eight|nine|ten)$/.test(word)) continue;
    if (word.match(SESSION_NOUN)?.[0] === word || word.match(PLACE_WORDS)?.[0] === word) continue;
    if (!provider || resolveProvider(word, extra) !== provider) return null;
  }

  // "close all claude sessions" / "close all sessions"
  if (isAll && (hasNoun || provider)) {
    return { positions: [], all: true, permanent, provider };
  }
  // "close claude session 1" / "close session 1,2" / "kill pane 3"
  if (positions.length > 0 && (hasNoun || provider || PLACE_WORDS.test(text))) {
    return { positions, all: false, permanent, provider };
  }
  // "close all claude sessions" handled above; "close the claude sessions"
  // (provider, plural noun, no number/all) → every session of that provider.
  if (provider && hasNoun) {
    return { positions: [], all: true, permanent, provider };
  }
  return null;
}
