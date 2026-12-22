<script lang="ts">
  // Which connected Slack workspace "act as me" uses when a send doesn't name
  // one: your global default, and an override for the current Otto workspace
  // (the override wins). Per person — other Otto users keep their own. Shown
  // under "Act as me in Slack" once two or more Slack workspaces are connected.
  import LoadState from '../../lib/components/LoadState.svelte';
  import { api } from '../../lib/api/client';
  import type { SlackAsMeDefault, SlackMeTeam } from '../../lib/api/types';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toastError } from '../../lib/toastError';
  import { loadErrorText } from '../../lib/loadError';
  import { useResourceSync } from '../../lib/resourceSync.svelte';

  interface Props {
    teams: SlackMeTeam[];
  }
  let { teams }: Props = $props();

  const wsId = $derived(ws.currentId);
  const wsName = $derived(ws.current?.name ?? 'this workspace');
  let cur = $state<SlackAsMeDefault | null>(null);
  let error = $state('');
  let busy = $state(false);

  const url = (id: string | null): string =>
    id ? `/workspaces/${encodeURIComponent(id)}/integrations/slack/as-me-default` : '/integrations/slack/as-me-default';

  let revision = $state(0);
  let generation = 0;
  $effect(() => {
    const id = wsId;
    void teams;
    void revision;
    const request = ++generation;
    cur = null;
    error = '';
    // Workspace reads proceed independently even if the previous workspace is saving.
    const active = () => request === generation && id === wsId;
    api.get<SlackAsMeDefault>(url(id))
      .then((d) => { if (active()) cur = d; })
      .catch((e) => { if (active()) error = loadErrorText(e); });
    return () => { generation++; };
  });

  /** Chosen in another window: replace what is shown without blanking it. */
  async function refresh(): Promise<void> {
    if (busy || (!cur && !error)) return;
    const id = wsId;
    const request = generation;
    try {
      const next = await api.get<SlackAsMeDefault>(url(id));
      if (request === generation && id === wsId && !busy) { cur = next; error = ''; }
    } catch { /* what is shown stays */ }
  }
  useResourceSync({ kinds: ['slack_identity'], refetch: refresh });

  async function save(level: 'global' | 'workspace', team: string): Promise<void> {
    const id = wsId;
    if (busy || !cur || (level === 'workspace' && !id)) return;
    const request = generation;
    busy = true;
    try {
      const saved = await api.put<SlackAsMeDefault>(url(level === 'workspace' ? id : null), { team_id: team || null });
      // Global changes affect the newly active workspace too. Re-read its override.
      if (level === 'global' || (request !== generation && id === wsId)) revision++;
      else if (request === generation && id === wsId) cur = saved;
    } catch (e) {
      if (request === generation && id === wsId) revision++;
      toastError('Couldn’t save the default Slack workspace', e);
    } finally {
      busy = false;
    }
  }
  const selected = $derived(teams.find(t => t.team_id === cur?.effective));
  const nameOf = (id: string): string => teams.find(t => t.team_id === id)?.team ?? 'Disconnected workspace';
</script>

<div class="defaults" data-testid="slack-as-me-defaults">
  {#if teams.length > 1 && cur}
  <div class="sd-row">
    <label class="lbl" for="slack-default-global">Default Slack workspace across Otto</label>
    <select id="slack-default-global" class="input" disabled={busy || !cur} value={cur?.global ?? ''}
      onchange={(e) => void save('global', (e.currentTarget as HTMLSelectElement).value)}>
      {#if cur.global && !teams.some(t => t.team_id === cur?.global)}<option value={cur.global}>Disconnected workspace</option>{/if}
      <option value="">None — ask each time</option>
      {#each teams as t (t.team_id)}<option value={t.team_id}>{t.team}</option>{/each}
    </select>
  </div>
  {/if}
  {#if wsId && teams.length > 1 && cur}
    <div class="sd-row">
      <label class="lbl" for="slack-default-ws">In {wsName}</label>
      <select id="slack-default-ws" class="input" disabled={busy || !cur} value={cur?.workspace ?? ''}
        onchange={(e) => void save('workspace', (e.currentTarget as HTMLSelectElement).value)}>
        {#if cur.workspace && !teams.some(t => t.team_id === cur?.workspace)}<option value={cur.workspace}>Disconnected workspace</option>{/if}
        <option value="">Use the default{cur?.global ? ` (${nameOf(cur.global)})` : ''}</option>
        {#each teams as t (t.team_id)}<option value={t.team_id}>{t.team}</option>{/each}
      </select>
    </div>
  {/if}
  <div role="status" class="hint">
    {#if error}
      <LoadState what={`the Slack destination for ${wsName}`} {error} empty variant="compact" onretry={() => revision++} />
    {:else if selected}
      In {wsName}, send as <strong>{selected.user}</strong> in <strong>{selected.team}</strong>
      ({cur?.workspace ? 'workspace override' : cur?.global ? 'your default' : 'only connected team'}).
      Choose the channel or recipient and approve each agent post.
    {:else if cur}
      {cur.effective || cur.workspace || cur.global ? 'That Slack workspace is disconnected.' : 'No Slack default is set. Ask every time.'}
      Choose a connected team and recipient before approving an agent post as yourself in {wsName}.
    {:else}
      {busy ? 'Saving Slack preferences…' : 'Checking the Slack destination…'}
    {/if}
  </div>
</div>

<style>
  .defaults { display: flex; flex-direction: column; gap: 6px; }
  .sd-row { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  .lbl { inline-size: min(240px, 100%); overflow-wrap: anywhere; font-size: var(--fs-s); color: var(--text-dim); }
  .sd-row select { min-inline-size: min(220px, 100%); max-inline-size: 100%; }
  .hint { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
</style>
