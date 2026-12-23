// What happens when an agent calls a tool, and why (pure; unit/toolEffect.test.ts).
// One of Otto's own tools is described from the catalog's facts (CP24: the
// default, the rules, the tokens, the switch), a registered server's tool from
// the daemon's own answer (CP8 `when_called`). Nothing here guesses: a fact an
// older daemon does not send is left out.
import { personalSlackTool, slackBotTool } from '../../lib/mcpApprovals.ts';
import { plural } from '../../lib/plural.ts';
import type { McpAutoApproveRef, McpToolEffect } from '../../lib/api/types.ts';
import { toolApprovalApplies, toolState, type CatalogTool, type SlackAccount } from './toolCatalog.ts';

export interface EffectTool extends CatalogTool {
  irreversible?: boolean;
  gated?: boolean;
  session_writer?: boolean;
  asks_when?: string | null;
  tokens_skip_approval?: number;
  auto_approved_by?: McpAutoApproveRef[];
}

export interface EffectContext {
  /** `mcp_require_approval_dangerous`: off means the default never asks. */
  approvalsOn: boolean;
  /** Outside clients are let in, so a token's write grant matters. */
  outside: boolean;
  /** The signed-in person's Slack accounts; null = not known yet. */
  accounts?: readonly SlackAccount[] | null;
}

export type EffectTone = 'plain' | 'ask' | 'off';
export interface Effect {
  /** "When an agent calls it". */
  what: string;
  /** "Why". */
  why: string;
  tone: EffectTone;
  /** The same in one sentence, for the tool's own pane. */
  sentence: string;
}

export const bareName = (name: string): string => name.replace(/^otto\./, '');

const WORDS: Record<string, string> = {
  api: 'API', aws: 'AWS', ci: 'CI', cpu: 'CPU', csv: 'CSV', db: 'database', ec2: 'EC2', eks: 'EKS', gha: 'GitHub Actions',
  http: 'HTTP', id: 'ID', ide: 'IDE', jira: 'Jira', argocd: 'Argo CD', jenkins: 'Jenkins', k8s: 'Kubernetes', mcp: 'MCP', otto: 'Otto', pr: 'pull request',
  prs: 'pull requests', rds: 'RDS', s3: 'S3', slack: 'Slack', sql: 'SQL', sqs: 'SQS', ssh: 'SSH', ui: 'UI', url: 'URL', confluence: 'Confluence',
};

/** `otto.create_pr` → "Create pull request": the id in words, the id itself
 *  is always shown beside it. */
export function toolTitle(name: string): string {
  const text = bareName(name).split('_').filter(Boolean).map((w) => WORDS[w] ?? w).join(' ');
  return text ? text[0].toUpperCase() + text.slice(1) : name;
}

const isUi = (t: EffectTool): boolean => bareName(t.name).startsWith('ui_');

/** Asks a person before any rule: the daemon's word, else (an older daemon)
 *  its published default, "tools that can change things". */
export const isGated = (t: EffectTool): boolean => t.gated ?? (t.mutating && !isUi(t));

/** "for 2 sessions" / "in 1 workspace" / "for some calls". */
function reach(rules: readonly McpAutoApproveRef[]): string {
  // An argument filter covers part of the calls wherever the rule applies.
  if (rules.some((r) => r.narrowed)) return 'for some calls';
  const sessions = new Set(rules.filter((r) => r.scope === 'session').map((r) => r.session_id));
  const spaces = new Set(rules.filter((r) => r.scope === 'workspace').map((r) => r.workspace_id));
  if (!spaces.size) return `for ${plural(sessions.size, 'session')}`;
  if (!sessions.size) return `in ${plural(spaces.size, 'workspace')}`;
  return `in ${plural(spaces.size, 'workspace')} and ${plural(sessions.size, 'session')}`;
}

const ruleWord = (rules: readonly McpAutoApproveRef[]): string =>
  rules.length === 1 ? `Rule: ${rules[0].name}` : plural(rules.length, 'rule');

/** What a call to one of Otto's own tools leads to. */
export function toolEffect(t: EffectTool, ctx: EffectContext): Effect {
  if (!t.enabled) {
    return {
      what: 'Off',
      why: t.session_writer ? 'Sessions in Otto can still use it' : '',
      tone: 'off',
      sentence: t.session_writer
        ? 'Off for outside clients. Sessions in Otto can still use it.'
        : 'Off. Agents can’t call it.',
    };
  }
  const rules = t.auto_approved_by ?? [];
  if (t.person_only || personalSlackTool(t.name)) {
    return { what: 'Always asks you', why: 'A person decides', tone: 'ask', sentence: 'Always asks you. No rule can answer for you.' };
  }
  if (!isGated(t)) {
    const [why, sentence] = isUi(t)
      ? ['Needs UI control', 'Runs in sessions you gave control of the app. Others are refused.']
      : t.mutating
        ? ['Needs no approval', 'Runs without asking. This tool needs no approval.']
        : ['Read-only', 'Runs without asking, because it only reads.'];
    return { what: 'Runs', why, tone: 'plain', sentence };
  }

  // A person decides one case whatever the rules say, so "Runs" is not the
  // whole truth there. Slack's case is a sender, described by its own state.
  const slack = slackBotTool(t.name);
  const but = t.asks_when && !slack ? ` A person still decides when ${t.asks_when}.` : '';
  const runs = but ? 'Usually runs' : 'Runs';
  const free = (why: string, sentence: string): Effect => ({ what: runs, why, tone: 'plain', sentence: sentence + but });

  const skip = ctx.outside ? (t.tokens_skip_approval ?? 0) : 0;
  const tokens = skip ? `${plural(skip, 'token')} ${skip === 1 ? 'skips' : 'skip'} it` : '';

  if (slack) {
    const state = toolState(t, ctx.approvalsOn, ctx.accounts ?? null);
    if (state === 'Runs without asking') {
      return { what: 'Runs', why: rules.length ? ruleWord(rules) : 'Approvals are off', tone: 'plain', sentence: 'Runs without asking, as the bot and as you.' };
    }
    if (state !== 'Asks first') {
      return { what: 'Depends on the sender', why: state, tone: 'ask', sentence: `${state}.` };
    }
  } else {
    if (!toolApprovalApplies(t.name, ctx.approvalsOn)) return free('Approvals are off', 'Runs without asking, because default approvals are off.');
    const everywhere = rules.find((r) => r.scope === 'global' && !r.narrowed);
    if (everywhere || t.approval_exempt) {
      return free(everywhere ? `Rule: ${everywhere.name}` : 'Rule', 'Runs without asking, because a rule covers it everywhere.');
    }
    if (rules.length) {
      return {
        what: `Runs ${reach(rules)}`,
        why: [ruleWord(rules), tokens].filter(Boolean).join(' · '),
        tone: 'plain',
        sentence: `Asks you by default. ${rules.length === 1 ? 'One rule lets' : `${rules.length} rules let`} it run without asking:`,
      };
    }
  }

  if (t.irreversible && !skip) {
    return { what: 'Always asks you', why: 'Can’t be undone', tone: 'ask', sentence: 'Always asks you, because it can’t be undone.' };
  }
  const base = t.irreversible ? 'Can’t be undone' : 'Default';
  return {
    what: 'Asks you',
    why: tokens ? `${base} · ${tokens}` : base,
    tone: 'ask',
    sentence: tokens
      ? `Asks you by default. ${plural(skip, 'access token')} with write access ${skip === 1 ? 'runs' : 'run'} it without asking.`
      : 'Asks you by default.',
  };
}

const SERVER_WHY: Record<McpToolEffect['source'], string> = {
  default: 'Default',
  server_direct: 'Otto doesn’t check this server',
  server_off: 'The server is off',
  workspace: 'Not available in this workspace',
  access: 'You may not call it',
  allowlist: 'Workspace allowlist',
  server_default: 'The server’s default',
  tool_off: 'The tool is off',
  policy: 'Policy',
  changed: 'Changed since its review',
  tool: 'This tool’s setting',
  dangerous: 'Marked dangerous',
};

/** The same two answers for a tool of a registered server, as the daemon
 *  decided them. Null when it did not say (an older daemon). */
export function serverToolEffect(e: McpToolEffect | null | undefined): Omit<Effect, 'sentence'> | null {
  if (!e) return null;
  const why = e.source === 'policy' && e.policy ? `Policy: ${e.policy}` : (SERVER_WHY[e.source] ?? e.source);
  switch (e.effect) {
    case 'runs':
      return { what: 'Runs', why, tone: 'plain' };
    case 'direct':
      return { what: 'Runs directly', why, tone: 'plain' };
    case 'asks':
      return { what: 'Asks you', why, tone: 'ask' };
    case 'previews':
      return { what: e.then_asks ? 'Previews, then asks you' : 'Previews first', why, tone: e.then_asks ? 'ask' : 'plain' };
    default:
      return { what: 'Refused', why, tone: 'off' };
  }
}
