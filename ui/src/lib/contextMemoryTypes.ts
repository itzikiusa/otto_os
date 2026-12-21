// Shared types, deterministic token/hash helpers, and refresh-safe project-keyed
// persistence for Workspace Context & Memory Pass 5 workflows (OT-07.04..25).
import { safeJsonParseObject } from './safeJson.ts';

export type ContextProvider =
  | 'claude'
  | 'codex'
  | 'agy'
  | 'grok'
  | 'opencode'
  | 'pi'
  | 'gemini'
  | 'muse'
  | 'shell'
  | (string & {});

export interface SkillDoc {
  name: string;
  description: string;
  sourcePath: string;
  body: string;
}

export interface ProjectContextConfig {
  workspaceId: string;
  projectName: string;
  rootPath: string;
  contextVersion: number;
  soulName?: string | null;
  soulBody?: string;
  skills: SkillDoc[];
  extraContextMd?: string;
  goalMd?: string;
  memoryMd?: string;
  decisionsMd?: string;
  repoRulesMd?: string;
  references: string[];
  artifacts: string[];
  includeMemory: boolean;
  includeRepoMap: boolean;
  repoMapMd?: string;
  memoryBriefMd?: string;
  threadContextProviders?: string[];
}

export interface ContextSectionBlock {
  id: string;
  label: string;
  category: string;
  origin: string;
  scope: string;
  optional: boolean;
  priority: number;
  markdown: string;
}

export interface KeyValueStorage {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
  removeItem?(key: string): void;
}

export class MemoryStorage implements KeyValueStorage {
  private readonly map = new Map<string, string>();

  getItem(key: string): string | null {
    return this.map.has(key) ? (this.map.get(key) ?? null) : null;
  }

  setItem(key: string, value: string): void {
    this.map.set(key, value);
  }

  removeItem(key: string): void {
    this.map.delete(key);
  }
}

export const CONTEXT_STATE_STORAGE_PREFIX = 'otto.context.project.v1:';
export const MAX_CODEX_INLINE_BYTES = 4 * 1024;
export const DEFAULT_CONTEXT_WINDOW_TOKENS = 128_000;
export const DEFAULT_MIN_USER_REQUEST_TOKENS = 4_096;
export const DEFAULT_RESPONSE_HEADROOM_TOKENS = 4_096;

/** Deterministic token estimator matching `otto-context::inspect::estimate_tokens`. */
export function estimateTokens(text: string): number {
  const trimmed = text.trim();
  if (trimmed.length === 0) return 0;
  const charEst = Math.ceil(trimmed.length / 4);
  const words = trimmed.split(/\s+/).filter(Boolean).length;
  const wordEst = Math.ceil((words * 4) / 3);
  return Math.max(charEst, wordEst);
}

/** Deterministic FNV-1a 64-bit hex fingerprint for bundle & file freshness checks. */
export function contentFingerprint(text: string): string {
  let hash = 0xcbf29ce484222325n;
  const prime = 0x100000001b3n;
  const mask = 0xffffffffffffffffn;
  for (let i = 0; i < text.length; i += 1) {
    hash ^= BigInt(text.charCodeAt(i));
    hash = (hash * prime) & mask;
  }
  return hash.toString(16).padStart(16, '0');
}

/** Normalize a relative path inside a workspace and reject parent traversal. */
export function confineRelativePath(raw: string): string | null {
  const trimmed = raw.trim().replace(/\\/g, '/');
  if (!trimmed || trimmed.startsWith('/') || /^[a-zA-Z]:/.test(trimmed)) return null;
  const parts = trimmed.split('/');
  const clean: string[] = [];
  for (const part of parts) {
    if (!part || part === '.') continue;
    if (part === '..') return null;
    clean.push(part);
  }
  return clean.length > 0 ? clean.join('/') : null;
}

/** Refresh-safe project-scoped persistence helper using `safeJsonParseObject`. */
export function saveProjectScopedRecord<T extends object>(
  storage: KeyValueStorage,
  namespace: string,
  workspaceId: string,
  payload: T,
): void {
  const key = `${CONTEXT_STATE_STORAGE_PREFIX}${namespace}:${workspaceId}`;
  storage.setItem(
    key,
    JSON.stringify({
      workspaceId,
      savedAt: new Date().toISOString(),
      payload,
    }),
  );
}

/** Load a project-scoped persisted record, failing closed on workspace mismatch. */
export function loadProjectScopedRecord<T extends object>(
  storage: KeyValueStorage,
  namespace: string,
  workspaceId: string,
  fallback: T,
): T {
  const key = `${CONTEXT_STATE_STORAGE_PREFIX}${namespace}:${workspaceId}`;
  const raw = storage.getItem(key);
  const envelope = safeJsonParseObject<{ workspaceId?: string; payload?: T } | null>(raw, null);
  if (!envelope || envelope.workspaceId !== workspaceId || !envelope.payload) {
    return fallback;
  }
  return envelope.payload;
}
