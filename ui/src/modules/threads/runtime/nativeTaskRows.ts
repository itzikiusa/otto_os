import type { BackgroundTask, TurnItem } from '../../../lib/api/types';
import { SWARM_ROW } from './swarmTasks.ts';

export type NativeTaskStatus = 'running' | 'needs-you' | 'done' | 'failed' | 'stopped';
const NATIVE_AGENT_TOOLS = new Set([
  'invoke_subagent', 'delegate_to_agent', 'otto_personal_agent_delegate',
  'mcp__otto__otto_personal_agent_delegate', 'mcp_otto_otto_personal_agent_delegate',
  'Agent', 'Task', 'spawn_agent', 'subagent',
]);
const taskLabelKey = (label: string): string => label.trim().replace(/\s+/g, ' ').toLowerCase();
const taskStatus = (status: string): NativeTaskStatus => {
  if (status === 'running' || status === 'pending') return 'running';
  if (status === 'waiting') return 'needs-you';
  if (status === 'failed') return 'failed';
  if (status === 'stopped' || status === 'cancelled' || status === 'interrupted') return 'stopped';
  return 'done';
};

export function nativeTaskRows(items: readonly TurnItem[], agentWork: readonly BackgroundTask[], itemByTask = new Map<string, string>()) {
  const out: Array<{ id: string; itemId: string | null; label: string; status: NativeTaskStatus }> = [];
  const ids = new Set<string>();
  const labels = new Set<string>();
  const add = (id: string, itemId: string | null, label: string, status: NativeTaskStatus): void => {
    ids.add(id);
    if (itemId) ids.add(itemId);
    labels.add(taskLabelKey(label));
    out.push({ id, itemId, label: label.trim(), status });
  };
  for (const it of items) {
    if (it.type === 'subagent') {
      add(it.id, it.id, it.description || it.title || it.subagent_type || 'Subagent', taskStatus(it.status));
      if (it.tool_name === 'swarm' && it.description) ids.add(`${SWARM_ROW}${it.description}`);
    } else if (it.type === 'dynamic_tool' && !it.parent_item_id && NATIVE_AGENT_TOOLS.has(it.tool_name)) {
      const input = it.input && typeof it.input === 'object' ? it.input as Record<string, unknown> : {};
      const label = [input.Role, input.role, input.description, input.agent, input.TypeName, input.subagent_type, it.title]
        .find((v): v is string => typeof v === 'string' && v.trim() !== '') ?? 'Subagent';
      add(it.id, it.id, label, taskStatus(it.status));
    }
  }
  // The provider's final notice carries task_id, while its card carries
  // item_id. Remember the link from the live background list after it settles.
  for (const bg of agentWork) if (bg.item_id) itemByTask.set(bg.id, bg.item_id);
  const claimedCards = new Set<string>(itemByTask.values());
  const cardRows = out.length;
  for (const it of items) {
    if (it.type !== 'system_notice') continue;
    const settlement = it.task_settlement;
    const legacy = /^Background agent (finished|failed|stopped): (.+)$/s.exec(it.message);
    const marker = /\[otto-agent:([^\]]+)\]/.exec(it.message);
    const label = (settlement?.kind === 'agent' ? settlement.label : null) ?? legacy?.[2] ?? marker?.[1];
    if (!label || ids.has(it.id)) continue;
    const labelKey = taskLabelKey(label);
    const taskId = settlement?.task_id || (it.id.startsWith('bg:') ? it.id.slice(3) : null);
    if (taskId) {
      const itemId = itemByTask.get(taskId);
      if (ids.has(taskId) || (itemId && ids.has(itemId))) continue;
      // After a reload or section remount, `itemByTask` starts empty: pair a
      // settled subagent card with its own settlement notice once, without
      // collapsing distinct notice-only tasks or already-claimed cards.
      if (!agentWork.some((bg) => bg.id === taskId)) {
        const match = out.slice(0, cardRows).find(
          (row) => row.status !== 'running' && !claimedCards.has(row.id) && taskLabelKey(row.label) === labelKey,
        );
        if (match) {
          claimedCards.add(match.id);
          itemByTask.set(taskId, match.id);
          continue;
        }
      }
      ids.add(taskId);
    } else if (labels.has(labelKey) || agentWork.some((bg) => taskLabelKey(bg.label) === labelKey)) continue;
    add(it.id, it.id, label, taskStatus(settlement?.status ?? legacy?.[1] ?? it.status));
  }
  for (const bg of agentWork) {
    const swarm = bg.kind === 'swarm';
    const id = swarm ? `${SWARM_ROW}${bg.label}` : bg.id;
    if (ids.has(id) || ids.has(bg.id) || (bg.item_id && ids.has(bg.item_id))) continue;
    add(id, swarm ? null : bg.item_id ?? null, bg.label || 'Background agent', 'running');
  }
  return out;
}
