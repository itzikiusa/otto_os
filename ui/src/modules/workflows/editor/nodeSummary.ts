// A node card's icon, second line and tags (pure; ux.md §9.2). The icon
// carries the family on a neutral tile; the line says what the step does in
// words — an agent step's purpose ("Write tests from the brief"), "6 lenses ×
// Claude, Codex · pass ≥ 80", "Runs pr_gates.sh · 15 min limit" — never the
// kind's raw name. The model shows only where a step departs from the
// workflow's default (`nodeTags`), so a card never reads "Claude · Default · Default".
import type { WorkflowNode } from '../../../lib/api/types';
import type { IconName } from '../../../lib/components/Icon.svelte';
import { formatSeconds } from '../../../lib/metric-format.ts';

type Params = Record<string, unknown>;

/** Kinds that run an agent: the only ones with provider / model controls. */
export const AGENT_KINDS: readonly string[] = [
  'agent_prompt', 'prepare_context', 'product_analyze', 'product_rewrite', 'product_plan', 'canvas', 'git_pr', 'self_improve',
];

const ICONS: Record<string, IconName> = {
  manual_trigger: 'play',
  review_run: 'eye',
  git_checkout: 'branch',
  script: 'command',
  post_review_comments: 'comment',
  condition: 'function',
  loop: 'refresh',
  delay: 'clock',
  human_approval: 'shield',
  budget_gate: 'gauge',
  check: 'target',
  http_request: 'globe',
  api_run: 'globe',
  db_query: 'db',
  db_execute: 'db',
  broker_peek: 'server',
  channel_notify: 'bell',
  log: 'file',
  transform: 'file',
};

export function nodeIcon(kind: string): IconName {
  return ICONS[kind] ?? (AGENT_KINDS.includes(kind) ? 'assistant' : 'box');
}

const PROVIDER_NAMES: Record<string, string> = {
  claude: 'Claude', codex: 'Codex', agy: 'Agy', gemini: 'Gemini', grok: 'Grok', opencode: 'OpenCode', pi: 'Pi', muse: 'Muse',
};
/** "Claude", "Codex", a custom provider's own slug capitalised. */
export function providerName(p: string): string {
  return PROVIDER_NAMES[p] ?? (p ? p[0].toUpperCase() + p.slice(1) : 'Default');
}

const EFFORT_NAMES: Record<string, string> = { low: 'Low', medium: 'Medium', high: 'High', xhigh: 'Extra high', max: 'Max', ultra: 'Ultra', persistent: 'Persistent' };

/** "Claude · Default · High": provider, model (empty = Default), effort. */
export function modelChip(p: Params, defaultProvider = ''): string {
  const prov = str(p.provider) || defaultProvider;
  return [providerName(prov), str(p.model) || 'Default', EFFORT_NAMES[str(p.effort)] ?? 'Default'].join(' · ');
}

const str = (v: unknown): string => (typeof v === 'string' ? v.trim() : '');
const list = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);
const cut = (s: string, n: number): string => (s.length > n ? `${s.slice(0, n - 1)}…` : s);

// Mirror workflow_engine/nodes/mod.rs: unsigned whole milliseconds, capped
// even for saved or imported workflows that exceed the inspector maximum.
export const MAX_DELAY_MS = 10_000;
function waits(value: unknown): string {
  const ms = typeof value === 'number' && Number.isInteger(value) && value >= 0 ? value : 0;
  if (ms > MAX_DELAY_MS) return `${formatSeconds(MAX_DELAY_MS / 1000)} (maximum)`;
  return ms % 1000 === 0 ? formatSeconds(ms / 1000) : `${ms} ms`;
}

/** The script a command runs ("pr_gates.sh"), else its first word. */
function scriptName(command: string): string {
  const words = command.split(/\s+/).filter(Boolean);
  const file = words.find((w) => /\.(sh|py|js|mjs|ts|rb|pl)$/.test(w)) ?? words[0] ?? '';
  return file.split('/').pop() ?? file;
}

export interface SummaryContext {
  /** The workflow's other steps, to name a continued thread's step. */
  nodes?: readonly WorkflowNode[];
  /** The provider an empty pick resolves to. */
  defaultProvider?: string;
  /** Kinds of the workflow's triggers (chat, schedule, webhook, event). */
  triggerKinds?: readonly string[];
}

const TRIGGER_WORDS: Record<string, string> = { chat: 'Chat', schedule: 'Schedule', webhook: 'Webhook', event: 'Event' };

export function nodeSummary(node: WorkflowNode, ctx: SummaryContext = {}): string {
  const p = (node.params ?? {}) as Params;
  switch (node.kind) {
    case 'manual_trigger': {
      const by = [...new Set((ctx.triggerKinds ?? []).map((k) => TRIGGER_WORDS[k] ?? k))];
      const n = Array.isArray(p.inputs) ? p.inputs.length : 0;
      return [by.length ? `${by.join(', ')} or manual` : 'Manual', n ? `${n} ${n === 1 ? 'input' : 'inputs'}` : ''].filter(Boolean).join(' · ');
    }
    case 'review_run': {
      const rows = Array.isArray(p.reviewers) ? (p.reviewers as Params[]) : [];
      const provs = [...new Set(rows.flatMap((r) => list(r.providers)))].map(providerName);
      const lenses = rows.length ? `${rows.length} ${rows.length === 1 ? 'lens' : 'lenses'}${provs.length ? ` × ${provs.join(', ')}` : ''}` : 'Default lenses';
      return `${lenses} · pass ≥ ${typeof p.threshold === 'number' ? p.threshold : 80}`;
    }
    case 'git_checkout':
      return p.mode === 'branch' ? 'Branch from input, then base' : 'PR from input, then branch';
    case 'script': {
      const cmd = str(p.command);
      const min = Math.round((typeof p.timeout_s === 'number' ? p.timeout_s : 900) / 60);
      return cmd ? `Runs ${scriptName(cmd)} · ${min} min limit` : 'No command yet';
    }
    case 'post_review_comments': {
      const inline = p.inline === undefined ? ['bug', 'warn'] : list(p.inline);
      const parts = [inline.length ? `${inline.join(' and ')} inline` : 'Nothing inline'];
      if (p.info !== 'skip') parts.push('notes combined');
      if (p.summary !== false) parts.push('summary');
      return parts.join(' · ').replace(/^./, (c) => c.toUpperCase());
    }
    case 'check': {
      const crit = Array.isArray(p.criteria) ? (p.criteria as Params[]) : [];
      const you = crit.filter((c) => c.verify === 'human').length;
      return crit.length ? `${crit.length} ${crit.length === 1 ? 'criterion' : 'criteria'}${you ? ` · ${you} by you` : ''}` : 'No criteria yet';
    }
    case 'condition':
      return str(p.expr) || 'No expression yet';
    case 'loop': {
      const max = typeof p.max_iterations === 'number' ? p.max_iterations : null;
      const until = str(p.until);
      return [max ? `Up to ${max} times` : 'Repeats', until ? `until ${until}` : ''].filter(Boolean).join(' · ');
    }
    case 'delay':
      return `Waits ${waits(p.ms)}`;
    case 'human_approval':
      return str(p.prompt) ? `Asks: ${cut(str(p.prompt), 60)}` : 'Waits for your approval';
    case 'http_request':
    case 'api_run': {
      const url = str(p.url);
      let host = url;
      try {
        host = new URL(url).host || url;
      } catch {
        /* not a full URL yet: show what was typed */
      }
      return `${(str(p.method) || 'GET').toUpperCase()} ${host || '…'}`;
    }
    case 'db_query':
      return str(p.statement) ? cut(str(p.statement).replace(/\s+/g, ' '), 40) : 'No query yet';
    case 'db_execute': {
      const by = str((p.allow_write as Params | undefined)?.by);
      const mark = by === 'migrated from db_query' ? ' · migrated from DB Query' : by ? ' · writes allowed' : '';
      return (str(p.statement) ? cut(str(p.statement).replace(/\s+/g, ' '), 40) : 'No statement yet') + mark;
    }
    case 'broker_peek':
      return str(p.topic) || 'No topic yet';
    case 'channel_notify': {
      const ch = str(p.channel);
      return [ch === 'slack' ? 'Slack' : ch === 'telegram' ? 'Telegram' : ch || 'Every enabled channel', str(p.message) ? cut(str(p.message), 40) : ''].filter(Boolean).join(' · ');
    }
    case 'prepare_context':
      // An agent runs only when the step has a prompt.
      if (!str(p.prompt)) return 'Fetches the Jira ticket';
      break;
    case 'log':
      return 'Records the data in the run log';
    case 'transform':
      return 'Sets fields on the data';
  }
  if (AGENT_KINDS.includes(node.kind)) return purposeLine(p.prompt) || AGENT_PURPOSE[node.kind] || 'No prompt yet';
  return '';
}

/** What an agent step without its own prompt does. */
const AGENT_PURPOSE: Record<string, string> = {
  product_analyze: 'Analyzes the story',
  product_rewrite: 'Rewrites the story',
  product_plan: 'Plans the work for the story',
  canvas: 'Draws a diagram',
  git_pr: 'Opens a pull request',
  self_improve: 'Offers skill and memory improvements',
  prepare_context: 'Fetches the Jira ticket',
};

/** The first sentence of a prompt, without markdown marks or test-script lines. */
export function purposeLine(prompt: unknown): string {
  const line = str(prompt).split('\n').map((l) => l.replace(/^[#>*\-\s]+/, '').trim())
    .find((l) => l && !/^OTTO_FAKE:/i.test(l)) ?? '';
  const sentence = line.split(/(?<=[.!?])\s/)[0].replace(/[.:;]$/, '');
  return cut(sentence, 72);
}

/** A small word on a card: an approval gate, a loop, a retry policy, a
 *  model that differs from the default, a continued thread. */
export interface NodeTag {
  id: 'approval' | 'loop' | 'retry' | 'model' | 'continues';
  icon: IconName;
  word: string;
  title: string;
}

/** The card's tags, in a fixed order. `defaultProvider` is what an empty pick
 *  resolves to — the workflow default the header names once. */
export function nodeTags(node: WorkflowNode, ctx: SummaryContext = {}): NodeTag[] {
  const p = (node.params ?? {}) as Params;
  const out: NodeTag[] = [];
  if (node.kind === 'human_approval') out.push({ id: 'approval', icon: 'shield', word: 'Approval', title: 'The run waits here until a person approves' });
  if (node.kind === 'loop') {
    const max = typeof p.max_iterations === 'number' ? p.max_iterations : null;
    out.push({ id: 'loop', icon: 'refresh', word: max ? `Loop ×${max}` : 'Loop', title: max ? `Repeats up to ${max} times` : 'Repeats until its condition holds' });
  }
  const tries = typeof node.retry?.max_attempts === 'number' ? node.retry.max_attempts : 0;
  if (tries > 1) out.push({ id: 'retry', icon: 'refresh', word: `Retry ×${tries}`, title: `Tries up to ${tries} times if it fails` });
  const runsAgent = AGENT_KINDS.includes(node.kind) && !(node.kind === 'prepare_context' && !str(p.prompt));
  if (runsAgent) {
    const model = modelTag(p, ctx.defaultProvider ?? '');
    if (model) out.push({ id: 'model', icon: 'assistant', word: model, title: `Runs on ${model} instead of the workflow default` });
    const from = str(p.continue_from);
    const src = from ? ctx.nodes?.find((n) => n.id === from) : undefined;
    if (src) out.push({ id: 'continues', icon: 'link', word: 'Continues', title: `Continues the conversation of “${src.name || src.id}”` });
  }
  return out;
}

/** "Codex · gpt-5 · High" — only the parts that differ from the default
 *  (empty when the step uses the default provider, model and effort). */
export function modelTag(p: Params, defaultProvider: string): string {
  const prov = str(p.provider);
  const parts: string[] = [];
  if (prov && prov !== defaultProvider) parts.push(providerName(prov));
  if (str(p.model)) parts.push(str(p.model));
  const effort = EFFORT_NAMES[str(p.effort)];
  if (effort) parts.push(parts.length ? effort : `${effort} effort`);
  return parts.join(' · ');
}

/** "Claude · default model · default effort": the workflow default, said once. */
export function defaultsLine(defaultProvider: string): string {
  return `Agent steps use ${providerName(defaultProvider)} with its default model and effort unless a step says otherwise.`;
}
