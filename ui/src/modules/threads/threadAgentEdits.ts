// Collects already-loaded agent file edits for a repository so Threads can
// distinguish edits made by this thread, another agent, or local human work
// without starting new subscriptions or reaching into modules/agents/.
import type { Repo, Turn, TurnItem } from '../../lib/api/types';
import { loadedEdits } from '../../lib/stores/loadedEdits.svelte';
import { transcript } from '../../lib/stores/transcript.svelte';
import { ws } from '../../lib/stores/workspace.svelte';
import type { AgentEditRecord, AgentEditSource } from './changesOwnership';
import { runtimeThreads } from './runtime/runtimeThreads.svelte';
import { runtimeViews } from './runtime/runtimeView.svelte';

function editsFromItems(items: readonly TurnItem[] | undefined): AgentEditRecord[] {
  if (!items || items.length === 0) return [];
  const out: AgentEditRecord[] = [];
  for (const item of items) {
    if (
      item.type !== 'file_change' ||
      !item.turn_id ||
      item.parent_item_id ||
      item.status !== 'completed' ||
      item.error ||
      !item.file_name
    ) {
      continue;
    }
    out.push({
      filePath: item.file_name,
      patch: item.detail_omitted ? undefined : item.diff_str,
      oldStr: item.detail_omitted ? undefined : item.old_str,
      newStr: item.detail_omitted ? undefined : item.new_str,
      turnId: item.turn_id,
      timeMs: Date.parse(item.completed_at ?? item.updated_at) || undefined,
    });
  }
  return out;
}

function editsFromTurns(turns: readonly Turn[] | undefined): AgentEditRecord[] {
  if (!turns || turns.length === 0) return [];
  const out: AgentEditRecord[] = [];
  for (const turn of turns) {
    if (turn.role !== 'assistant') continue;
    const timeMs = Date.parse(turn.ts ?? '') || undefined;
    for (const block of turn.blocks) {
      if (block.kind !== 'tool_call' || (block.tool !== 'edit' && block.tool !== 'write') || !block.result?.ok) {
        continue;
      }
      const input = block.input as { file_path?: unknown; path?: unknown } | null;
      const filePath = block.result.file_path || input?.file_path || input?.path;
      if (typeof filePath !== 'string' || !filePath) continue;
      out.push({
        filePath,
        patch: block.result.elided ? undefined : (block.result.patch ?? undefined),
        turnId: turn.id,
        timeMs,
      });
    }
  }
  return out;
}

/** Gather loaded agent edit sources (structured runtime threads + terminal
 *  agent sessions) for `repo`, tagging `currentThreadId` as `isCurrentThread`. */
export function collectAgentEditSources(
  repo: Pick<Repo, 'workspace_id' | 'path'> | null | undefined,
  currentThreadId: string | null | undefined,
): AgentEditSource[] {
  if (!repo?.path) return [];
  const sources: AgentEditSource[] = [];
  const seenSessions = new Set<string>();

  for (const rt of Object.values(runtimeThreads.byId)) {
    if (rt.workspace_id !== repo.workspace_id) continue;
    const items = runtimeViews.projections[rt.id]?.items ?? loadedEdits.runtime?.(rt.id);
    const edits = editsFromItems(items);
    if (edits.length === 0) continue;
    seenSessions.add(rt.id);
    const ownerKey = rt.native_thread_id ? JSON.stringify([rt.provider, rt.native_thread_id]) : rt.id;
    sources.push({
      sessionId: rt.id,
      ownerKey,
      title: rt.title || 'Agent thread',
      cwd: rt.cwd,
      isCurrentThread: rt.id === currentThreadId,
      edits,
    });
  }

  for (const s of ws.sessions) {
    if (seenSessions.has(s.id) || s.archived || s.kind !== 'agent' || s.connection_id) continue;
    if (s.workspace_id !== repo.workspace_id) continue;
    const isStructured = s.meta?.runtime === 'structured';
    const edits = isStructured
      ? editsFromItems(runtimeViews.projections[s.id]?.items ?? loadedEdits.runtime?.(s.id))
      : (() => {
          const conv = transcript.peek(s.id);
          return conv && !conv.missed && !conv.error && !conv.unavailable ? editsFromTurns(conv.turns) : [];
        })();
    if (edits.length === 0) continue;
    const cwd = typeof s.meta?.nested_cwd === 'string' && s.meta.nested_cwd ? s.meta.nested_cwd : s.cwd;
    const ownerKey = s.provider_session_id
      ? JSON.stringify([s.meta?.nested_provider ?? s.provider, s.provider_session_id])
      : s.id;
    sources.push({
      sessionId: s.id,
      ownerKey,
      title: s.title || 'Agent session',
      cwd,
      isCurrentThread: s.id === currentThreadId,
      edits,
    });
  }

  return sources;
}
