import type { BackgroundTask, TurnItem } from '../../../lib/api/types';
import { plural } from '../../../lib/plural.ts';
import { SWARM_ROW } from './swarmTasks.ts';

export type NativeTaskStatus = 'queued' | 'running' | 'needs-you' | 'done' | 'failed' | 'stopped';
interface NativeTaskRow {
  id: string;
  itemId: string | null;
  label: string;
  status: NativeTaskStatus;
  sublabel?: string | null;
  stepSummary?: string | null;
  parent?: string | null;
}
const NATIVE_AGENT_TOOLS = new Set([
  'invoke_subagent', 'delegate_to_agent', 'Agent', 'Task', 'spawn_agent', 'subagent',
]);
const taskLabelKey = (label: string): string => label.trim().replace(/\s+/g, ' ').toLowerCase();
const taskStatus = (status: string): NativeTaskStatus => {
  if (status === 'pending') return 'queued';
  if (status === 'running') return 'running';
  if (status === 'waiting') return 'needs-you';
  if (status === 'failed') return 'failed';
  if (status === 'stopped' || status === 'cancelled' || status === 'interrupted') return 'stopped';
  return 'done';
};

export function nativeTaskRows(items: readonly TurnItem[], agentWork: readonly BackgroundTask[], itemByTask = new Map<string, string>()) {
  const out: NativeTaskRow[] = [];
  const ids = new Set<string>();
  const liveCards = new Set(agentWork.map((bg) => bg.item_id ?? bg.id));
  const labels = new Set<string>();
  const add = (id: string, itemId: string | null, label: string, status: NativeTaskStatus, info?: Pick<NativeTaskRow, 'sublabel' | 'stepSummary' | 'parent'>): void => {
    ids.add(id);
    if (itemId) ids.add(itemId);
    labels.add(taskLabelKey(label));
    out.push({ id, itemId, label: label.trim(), status, ...info });
  };
  for (const it of items) {
    if (it.type === 'subagent') {
      const label = it.description || it.title || it.subagent_type || 'Subagent';
      const status = it.tool_name === 'spawn_agent' && it.status === 'running' && !liveCards.has(it.id)
        ? 'queued' : taskStatus(it.status);
      const steps = it.tool_uses > 0 ? plural(it.tool_uses, 'step') : null;
      const progress = status === 'running' || status === 'needs-you'
        ? ([steps, it.last_tool].filter(Boolean).join(' · ') || it.error || null)
        : (it.error || it.output || steps || it.last_tool || null);
      add(it.id, it.id, label, status, {
        sublabel: it.subagent_type !== label ? it.subagent_type : null,
        stepSummary: progress && progress !== label ? progress.slice(0, 180).trim() : null,
        parent: it.parent_item_id,
      });
      if (it.tool_name === 'swarm' && it.description) ids.add(`${SWARM_ROW}${it.description}`);
    } else if (it.type === 'dynamic_tool' && !it.parent_item_id && NATIVE_AGENT_TOOLS.has(it.tool_name)) {
      const input = it.input && typeof it.input === 'object' ? it.input as Record<string, unknown> : {};
      const label = [input.Role, input.role, input.description, input.agent, input.TypeName, input.subagent_type, it.title]
        .find((v): v is string => typeof v === 'string' && v.trim() !== '') ?? 'Subagent';
      add(it.id, it.id, label, taskStatus(it.status), {
        sublabel: typeof input.model === 'string' ? input.model : null,
        stepSummary: (it.error || it.output || '').slice(0, 180).trim(),
      });
    }
  }
  // The provider's final notice carries task_id, while its card carries
  // item_id. Remember the link from the live background list after it settles.
  for (const bg of agentWork) if (bg.item_id) itemByTask.set(bg.id, bg.item_id);
  const claimedCards = new Set<string>(itemByTask.values());
  // Index once on replay. Searching and copying every card for each
  // terminal notice was quadratic on long-running fan-outs.
  const unclaimedByLabel = new Map<string, string[]>();
  for (let i = out.length - 1; i >= 0; i--) {
    const row = out[i];
    if (claimedCards.has(row.id) || !['done', 'stopped', 'failed'].includes(row.status)) continue;
    const key = taskLabelKey(row.label);
    const ids = unclaimedByLabel.get(key) ?? [];
    ids.push(row.id);
    unclaimedByLabel.set(key, ids);
  }
  const liveIds = new Set(agentWork.map((task) => task.id));
  const liveLabels = new Set(agentWork.map((task) => taskLabelKey(task.label)));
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
      if (!liveIds.has(taskId)) {
        const match = unclaimedByLabel.get(labelKey)?.pop();
        if (match) {
          itemByTask.set(taskId, match);
          ids.add(taskId);
          continue;
        }
      }
      ids.add(taskId);
    } else if (labels.has(labelKey) || liveLabels.has(labelKey)) continue;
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
