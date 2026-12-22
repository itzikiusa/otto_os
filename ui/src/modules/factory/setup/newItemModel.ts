// The New work item form, without a component: its fields, the request it
// sends (create and preview alike) and the attachment rules of the start
// route. Import-free apart from types and plain helpers, so node:test covers it.
import type { CreateFactoryItemReq, FactoryAutonomy, FactoryConfigPatch, FactoryDepth, FactoryKind, FactoryPreviewReq, FactorySettings, FlowPreset, PromptImage } from '../../../lib/api/types';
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
