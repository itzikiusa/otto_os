import { safeJsonParse } from '../../lib/safeJson.ts';
// Shared types and localStorage persistence helpers for threadsStore.svelte.ts.

export type ThreadsLayoutMode = 'single' | 'split' | 'grid';
/** The right panel's view: Changes, Files and Browser are tabs; the rest open from More. */
export type ThreadsInspectorTab = 'changes' | 'files' | 'browser' | 'more' | 'side' | 'pr' | 'connections' | 'tasks' | 'subagent';

export interface OpenFileTab {
  path: string;
  line?: number | null;
  col?: number | null;
  pinned?: boolean;
  source?: boolean;
}

/** A file belongs to this daemon, workspace and thread (or new-thread stage). */
export function threadFileKey(host: string, workspaceId: string | null, sessionId: string | null): string {
  return JSON.stringify([host, workspaceId, sessionId]);
}

export interface WorkspaceFileTabs {
  tabs: OpenFileTab[];
  activeFilePath: string | null;
}

export interface PeerTimelineItem {
  id: string;
  ts: string;
  kind: 'message' | 'broadcast';
  fromSessionId: string | null;
  fromTitle: string;
  toSessionId: string | null;
  toTitle: string;
  summary: string;
}

export interface ProjectScript {
  name: string;
  command: string;
}

export interface McpDbActivity {
  activity_id: string;
  connection_id?: string | null;
  session_id?: string | null;
  session_title?: string | null;
  tool: string;
  sql: string;
  status: string;
  row_count?: number | null;
  duration_ms?: number | null;
  columns?: string[];
  rows_preview?: unknown[][];
  error?: string | null;
  ts: string;
}

export interface PersistedThreadsPrefs {
  inbox?: import('./threadInboxState').ThreadInboxPrefs;
  pinnedIds?: string[];
  settledIds?: string[];
  paneIds?: string[];
  focusedSessionId?: string | null;
  layoutMode?: ThreadsLayoutMode;
  sidebarOpen?: boolean;
  inspectorOpen?: boolean;
  rightOpen?: boolean;
  collapseNav?: boolean;
  inspectorTab?: ThreadsInspectorTab;
  openFilesByWorkspace?: Record<string, WorkspaceFileTabs>;
  extraProjects?: string[];
  pinnedProjects?: string[];
  lastProject?: string | null;
  scriptsByProject?: Record<string, ProjectScript[]>;
  groupByProject?: boolean;
  /** Sidebar UI state persisted across reloads/module switches. */
  sidebarSearch?: string;
  historyExpanded?: boolean;
  workingExpanded?: boolean;
  foldedFamilies?: Record<string, boolean>;
  /** Split-pane divider percentage (25..75). */
  splitRatio?: number;
}

export const THREADS_STORAGE_KEY = 'otto_threads_v1';

export function clampSplitRatio(pct: number): number {
  return Math.max(25, Math.min(75, Math.round(pct)));
}

export function readThreadsPrefs(): PersistedThreadsPrefs {
  if (typeof localStorage === 'undefined') return {};
  try {
    const raw = localStorage.getItem(THREADS_STORAGE_KEY);
    if (!raw) return {};
    const parsed: unknown = safeJsonParse<unknown>(raw, null);
    return parsed && typeof parsed === 'object' ? (parsed as PersistedThreadsPrefs) : {};
  } catch {
    return {};
  }
}
