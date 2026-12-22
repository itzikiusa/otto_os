// The New work item form, without a component: its fields, the request it
// sends (create and preview alike) and the attachment rules of the start
// route. Import-free apart from types and plain helpers, so node:test covers it.
import type { CreateFactoryItemReq, FactoryAutonomy, FactoryConfigPatch, FactoryDepth, FactoryItemDetail, FactoryKind, FactoryPreviewReq, FactorySettings, FlowPreset, PromptImage } from '../../../lib/api/types';
import { safeJsonParse } from '../../../lib/safeJson.ts';
import { plural } from '../../../lib/plural.ts';
import { getPath, patchFromChanges, sameValue } from '../flowFields.ts';
import type { RepoChoice } from './pickerModel.ts';

export interface NewItemForm {
  request: string;
  attachments: PromptImage[];
  repo: RepoChoice | null;
  /** '' = the workspace's default branch, else the repository's current one. */
  base: string;
  kind: FactoryKind;
  /** null = the default flow for the kind. */
  flowId: string | null;
  /** null = the workspace's default. */
  depth: FactoryDepth | null;
  autonomy: FactoryAutonomy | null;
  skills: string[];
  links: string[];
  instructions: string;
  /** What "Customize" changed, over the flow. */
  config: FactoryConfigPatch;
}

export const emptyForm = (): NewItemForm => ({
  request: '', attachments: [], repo: null, base: '', kind: 'feature', flowId: null, depth: null, autonomy: null, skills: [], links: [], instructions: '', config: {},
});

/** Something worth keeping was typed or attached. */
export const formDirty = (f: NewItemForm): boolean =>
  !!f.request.trim() || f.attachments.length > 0 || f.links.length > 0 || f.skills.length > 0 || !!f.instructions.trim() || Object.keys(f.config).length > 0;

type Defaults = Pick<FactorySettings, 'depth' | 'autonomy' | 'base_branch' | 'flow_by_kind'> | null | undefined;

export const depthOf = (f: Pick<NewItemForm, 'depth'>, s: Defaults): FactoryDepth => f.depth ?? s?.depth ?? 'standard';
export const autonomyOf = (f: Pick<NewItemForm, 'autonomy'>, s: Defaults): FactoryAutonomy => f.autonomy ?? s?.autonomy ?? 'ask_before_ship';

/** Otto's own flow for a kind (otto-factory `preset_for`). */
export const BUILTIN_FOR_KIND: Record<FactoryKind, string> = {
  feature: 'feature-implementation',
  bug: 'bug-hunt-fix',
  performance: 'performance-optimization',
  chore: 'feature-implementation',
};
export function defaultFlowId(kind: FactoryKind, s: Defaults, presets: readonly Pick<FlowPreset, 'id'>[]): string {
  const own = s?.flow_by_kind?.[kind];
  return own && (!presets.length || presets.some((p) => p.id === own)) ? own : BUILTIN_FOR_KIND[kind];
}

/** What a preview asks about: everything but the request's words and files. */
export function previewReq(f: NewItemForm, s: Defaults): FactoryPreviewReq {
  // Only a branch picked here: the daemon adds the workspace's, and falls back where that one is not there.
  const base = f.base.trim();
  return {
    kind: f.kind,
    depth: depthOf(f, s),
    autonomy: autonomyOf(f, s),
    ...(f.repo ? (f.repo.here && f.repo.id ? { repo_id: f.repo.id } : { path: f.repo.path }) : {}),
    ...(base ? { base_branch: base } : {}),
    ...(f.flowId ? { flow_id: f.flowId } : {}),
    ...(f.skills.length ? { skills: f.skills } : {}),
    ...(f.links.length ? { links: f.links } : {}),
    ...(f.instructions.trim() ? { instructions: f.instructions.trim() } : {}),
    ...(Object.keys(f.config).length ? { config: f.config } : {}),
  };
}
export function createReq(f: NewItemForm, s: Defaults, start: boolean): CreateFactoryItemReq {
  return { ...previewReq(f, s), request: f.request, ...(f.attachments.length ? { attachments: f.attachments } : {}), start };
}

/** Another flow has other steps and its own security set-up: those edits go, the rest stays. */
export function configForFlow(patch: FactoryConfigPatch): { config: FactoryConfigPatch; dropped: boolean } {
  const { steps, security, ...rest } = patch;
  return { config: rest, dropped: steps !== undefined || security !== undefined };
}

/** "Use example" of a performance flow: a wide, measured search. */
export function wideSearch(readOnly: boolean, replay: boolean): { patch: FactoryConfigPatch; words: string } {
  return {
    patch: {
      discovery_passes: 5, finding_target: 100, ...(replay ? { speedup_target: 10 } : {}), max_parallel_agents: 6, delegate_questions_to_ai: true,
      ...(readOnly ? {} : { max_worktrees: 6, verify_fix_rounds: 5 }),
    },
    words: ['5 search passes', '100 candidates', replay ? '10× speedup' : '', '6 agents', readOnly ? '' : '6 worktrees', readOnly ? '' : '5 verify and fix rounds', 'the lead answers questions'].filter(Boolean).join(', '),
  };
}
/** Every value of `patch` is what `config` already has. */
export const alreadyIn = (config: object, patch: FactoryConfigPatch): boolean => Object.entries(patch).every(([k, v]) => sameValue(getPath(config, k), v));

// ── The draft kept over a reload ──────────────────────────────────────────

/** The form as text for this browser's storage, or null when there is nothing
 *  to keep. Never a secret: a security set-up holds sign-ins and an API
 *  check's requests hold headers, so both stay out; files are too large. */
export function packForm(f: NewItemForm): string | null {
  const { attachments, repo, config, ...rest } = f;
  const { security, checks, ...plain } = config;
  const kept = { ...rest, config: { ...plain, ...(checks && !checks.some((c) => c.requests?.length) ? { checks } : {}) } };
  const { attachments: _a, repo: _r, ...empty } = emptyForm();
  const lost = [
    attachments.length ? plural(attachments.length, 'file') : '',
    security ? 'the security set-up' : '',
    checks?.some((c) => c.requests?.length) ? 'the checks you changed' : '',
  ].filter(Boolean);
  if (!lost.length && sameValue(kept, empty)) return null;
  // A box holding no number yet is worth nothing to keep.
  return JSON.stringify({ ...kept, repo, lost }, (_k, v: unknown) => (typeof v === 'number' && Number.isNaN(v) ? undefined : v));
}

/** What `packForm` kept, and what it could not. Anything unreadable is left out. */
export function unpackForm(raw: string | null): { form: NewItemForm; lost: string[] } | null {
  const o = safeJsonParse<Record<string, unknown> | null>(raw, null);
  if (!o || typeof o !== 'object' || Array.isArray(o)) return null;
  const empty = emptyForm();
  const text = (v: unknown): string => (typeof v === 'string' ? v : '');
  const list = (v: unknown): string[] => (Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : []);
  const one = <T extends string>(v: unknown, of: readonly T[]): T | null => of.find((x) => x === v) ?? null;
  const r = o.repo as Partial<RepoChoice> | null | undefined;
  return {
    form: {
      request: text(o.request), attachments: [], base: text(o.base), instructions: text(o.instructions),
      repo: r && typeof r.path === 'string' && typeof r.name === 'string' ? { id: typeof r.id === 'string' ? r.id : null, name: r.name, path: r.path, here: r.here === true } : null,
      kind: one(o.kind, ['feature', 'bug', 'performance', 'chore']) ?? empty.kind,
      flowId: text(o.flowId) || null,
      depth: one(o.depth, ['quick', 'standard', 'deep']),
      autonomy: one(o.autonomy, ['ask_every_gate', 'ask_before_ship', 'hands_off']),
      skills: list(o.skills), links: list(o.links),
      config: o.config && typeof o.config === 'object' && !Array.isArray(o.config) ? (o.config as FactoryConfigPatch) : {},
    },
    lost: list(o.lost),
  };
}

// ── Attachments (the thread-flow start route's limits) ────────────────────

export const MAX_FILES = 6;
export const MAX_BYTES = 20 * 1024 * 1024;
export const ACCEPT = 'image/png,image/jpeg,image/gif,image/webp,application/pdf';
const TYPES = new Set(ACCEPT.split(','));

/** Decoded size of a base64 payload. */
export const base64Bytes = (s: string): number => Math.max(0, Math.floor((s.length * 3) / 4) - (s.endsWith('==') ? 2 : s.endsWith('=') ? 1 : 0));

/** Why a file can't join the ones already attached, or null. */
export function attachRefusal(file: { name: string; type: string; size: number }, have: readonly PromptImage[]): string | null {
  const name = file.name || 'The pasted file';
  if (!TYPES.has(file.type)) return `${name} was not added: only PNG, JPEG, GIF, WebP images and PDFs.`;
  if (have.length >= MAX_FILES) return `${name} was not added: a work item takes at most ${MAX_FILES} files.`;
  if (have.reduce((n, a) => n + base64Bytes(a.data_base64), 0) + file.size > MAX_BYTES) return `${name} was not added: attachments are limited to 20 MB together.`;
  return null;
}

export const isHttp = (v: string): boolean => /^https?:\/\/[^\s/]+/i.test(v);

// ── Starting an item over ─────────────────────────────────────────────────

/** The form that would make this item again (its repository is looked up
 *  apart), and what could not come along. */
export function formOf(d: FactoryItemDetail): { form: NewItemForm; lost: string[] } {
  const { security, ...config } = d.config ? patchFromChanges(d.config, d.config_changes ?? []) : ({} as FactoryConfigPatch);
  const files = d.attachments?.length ?? 0;
  return {
    form: {
      ...emptyForm(), request: d.request, base: d.base_from === 'item' ? (d.base_branch ?? '') : '', kind: d.kind,
      flowId: d.flow && !d.flow.missing ? d.flow.id : null, depth: d.depth, autonomy: d.autonomy,
      skills: d.skills ?? [], links: d.links ?? [], instructions: d.instructions ?? '', config,
    },
    lost: [
      files ? plural(files, 'file') : '',
      d.flow?.missing ? `the flow ${d.flow.name}, which was deleted` : '',
      security ? 'the security set-up' : '',
    ].filter(Boolean),
  };
}
