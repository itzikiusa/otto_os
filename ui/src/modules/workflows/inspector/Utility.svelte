<script lang="ts">
  import { formatNumber } from '../../../lib/intlCache';
  // The small utility kinds: delay, transform, game_engine, channel_notify,
  // budget_gate, human_approval and condition.
  import { api } from '../../../lib/api/client';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { OptionCache } from './options.svelte';
  import IdPicker from './IdPicker.svelte';
  import { approvalOwners } from '../approvalPolicy';
  import type { MemberEntry, WorkflowNode } from '../../../lib/api/types';
  import { agentProviders, defaultAgentProvider } from '../../../lib/providers';
  import { MAX_DELAY_MS } from '../editor/nodeSummary';
  import JsonLabel from './JsonLabel.svelte';
  import { jsonValue, paramJson, paramNum, paramStr, type SetParam } from './util';

  let { node, set, onzoom }: { node: WorkflowNode; set: SetParam; onzoom: (field: string, label: string) => void } = $props();
  const members = new OptionCache<MemberEntry>((wid) =>
    ws.myRole === 'admin' || auth.me?.is_root
      ? api.get<MemberEntry[]>(`/workspaces/${encodeURIComponent(wid)}/members`)
      : Promise.resolve([]));
</script>

{#if node.kind === 'delay'}
  <label for="np-ms">Wait (ms, maximum {formatNumber(MAX_DELAY_MS)})</label>
  <input
    id="np-ms"
    type="number"
    min="0"
    max={MAX_DELAY_MS}
    step="1"
    value={paramNum(node, 'ms', 0)}
    oninput={(e) => set('ms', Number(e.currentTarget.value))}
  />
{:else if node.kind === 'transform'}
  <JsonLabel forId="np-json" label="Merge JSON (object)" onzoom={() => onzoom('json', 'Merge JSON (object)')} />
  <textarea dir="ltr"
    id="np-json"
    rows="4"
    placeholder="&#123;&#125;"
    value={paramJson(node, 'json')}
    oninput={(e) => set('json', jsonValue(e.currentTarget.value))}
  ></textarea>
{:else if node.kind === 'game_engine'}
  <label for="np-game">Game type</label>
  <select
    id="np-game"
    value={paramStr(node, 'game') || 'slots'}
    onchange={(e) => set('game', e.currentTarget.value)}
  >
    <option value="slots">Slots (5×3)</option>
    <option value="crash">Crash (Aviator-style)</option>
    <option value="scratch">Scratch card</option>
  </select>
{:else if node.kind === 'channel_notify'}
  <label for="np-msg">Message</label>
  <textarea dir="auto"
    id="np-msg"
    rows="3"
    placeholder="Workflow step completed: &#123;reply&#125;"
    value={paramStr(node, 'message')}
    oninput={(e) => set('message', e.currentTarget.value)}
  ></textarea>
  <label for="np-ch">Channel</label>
  <select
    id="np-ch"
    value={paramStr(node, 'channel') || ''}
    onchange={(e) => set('channel', e.currentTarget.value || undefined)}
  >
    <option value="">Every enabled channel (Slack and Telegram)</option>
    <option value="slack">Slack</option>
    <option value="telegram">Telegram</option>
  </select>
{:else if node.kind === 'budget_gate'}
  <label for="np-provider">Provider (whose usage budget to check)</label>
  <select
    id="np-provider"
    value={paramStr(node, 'provider') || defaultAgentProvider()}
    onchange={(e) => set('provider', e.currentTarget.value)}
  >
    {#each agentProviders() as pv (pv)}<option value={pv}>{pv}</option>{/each}
  </select>
  <p class="node-hint">Errors the run if the provider budget is exceeded and enforcement is on.</p>
{:else if node.kind === 'human_approval'}
  <label for="np-aprompt">Approval prompt</label>
  <input dir="auto"
    id="np-aprompt"
    type="text"
    placeholder="Please review and approve to continue"
    value={paramStr(node, 'prompt')}
    oninput={(e) => set('prompt', e.currentTarget.value)}
  />
  <label for="np-owner">Approval owner</label>
  <IdPicker id="np-owner" value={paramStr(node, 'approval_owner_id')}
    cache={members} key={ws.currentId ?? ''} toOptions={(rows) => approvalOwners(rows, auth.me)}
    noun="editor" what="workspace editors" emptyLabel="Any workspace editor"
    placeholder="Workspace editor ID" onchange={(id) => set('approval_owner_id', id || undefined)} />
  <p class="node-hint">Only the assigned person can decide. Workspace admins can assign another editor.</p>
  <label for="np-expiry">Expires after (seconds)</label>
  <input id="np-expiry" type="number" min="60" step="1" value={paramNum(node, 'timeout_s', 86400)}
    onchange={(e) => set('timeout_s', e.currentTarget.value ? Math.max(60, Math.floor(e.currentTarget.valueAsNumber)) : undefined)} />
  <p class="node-hint">Expiry pauses the run. Resume to review a fresh request.</p>
  <label for="np-deny">On denial</label>
  <select id="np-deny" value={paramStr(node, 'route_rejection') === 'true' ? 'route' : 'stop'}
    onchange={(e) => set('route_rejection', e.currentTarget.value === 'route' ? true : undefined)}>
    <option value="stop">Stop the run</option>
    <option value="route">Follow denial connections only</option>
  </select>
  {#if paramStr(node, 'route_rejection') === 'true'}
    <p class="node-hint">Set the denial connection to <code dir="ltr">output.approved == false</code>. Without one, denial stops the run.</p>
  {/if}
{:else if node.kind === 'condition'}
  <label for="np-expr">Expression</label>
  <input dir="ltr"
    id="np-expr"
    type="text"
    placeholder="e.g. score >= 80"
    value={paramStr(node, 'expr')}
    oninput={(e) => set('expr', e.currentTarget.value)}
  />
  <p class="node-hint">Truthy → downstream nodes run; falsy → they’re skipped.</p>
{/if}
