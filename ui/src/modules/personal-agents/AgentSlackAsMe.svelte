<script lang="ts">
  // "Can act as me in Slack" for one personal agent: which of the OWNER's
  // connected Slack workspaces (Settings → Channels → Act as me in Slack) the
  // agent may act in as them — read DMs, search, post (always approval-gated),
  // mark unread. Default none. Only the owner can change it.
  import { onDestroy, untrack } from 'svelte';
  import { api } from '../../lib/api/client';
  import type { PersonalAgentSlackGrant } from '../../lib/api/types';
  import { confirmOutward } from '../../lib/confirmOutward';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { router } from '../../lib/router.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';

  interface Props { agentId: string }
  let { agentId }: Props = $props();
  const uid = $props.id();

  let grant = $state<PersonalAgentSlackGrant | null>(null);
  let picked = $state.raw<string[]>([]);
  let loading = $state(true);
  let loadError = $state('');
  let saving = $state(false);
  let loadSeq = 0;
  let saveSeq = 0;
  let destroyed = false;
  onDestroy(() => { destroyed = true; ++loadSeq; ++saveSeq; });
  const dirty = $derived(!!grant && [...picked].sort().join(',') !== [...grant.teams].sort().join(','));
  $effect(() => guardUnsaved(() => dirty, { what: 'this agent’s Slack permission' }));

  async function load(): Promise<void> {
    const seq = ++loadSeq;
    const id = agentId;
    loading = true;
    loadError = '';
    grant = null;
    picked = [];
    try {
      const g = await api.get<Partial<PersonalAgentSlackGrant>>(`/personal-agents/${encodeURIComponent(id)}/slack-as-me`);
      if (destroyed || seq !== loadSeq || id !== agentId) return;
      // An older daemon (or a partial reply) may omit the lists — never crash the panel.
      grant = { ...g, teams: g.teams ?? [], available: g.available ?? [], is_owner: g.is_owner ?? false } as PersonalAgentSlackGrant;
      picked = [...grant.teams];
    } catch (e) {
      if (!destroyed && seq === loadSeq && id === agentId) loadError = loadErrorText(e);
    } finally {
      if (!destroyed && seq === loadSeq && id === agentId) loading = false;
    }
  }
  $effect(() => {
    void agentId;
    untrack(() => {
      ++saveSeq;
      saving = false;
      void load();
    });
  });

  const pickedSet = $derived(new Set(picked));
  function toggle(id: string, on: boolean): void {
    picked = on ? [...picked.filter((t) => t !== id), id] : picked.filter((t) => t !== id);
  }

  async function save(): Promise<void> {
    if (saving || !grant) return;
    const id = agentId;
    const mySave = ++saveSeq;
    const nextTeams = [...picked];
    const grantTeams = new Set(grant.teams);
    const availById = new Map(grant.available.map((a) => [a.team_id, a]));
    const added = nextTeams.filter((t) => !grantTeams.has(t));
    if (added.length > 0) {
      const names = added.map((tid) => {
        const match = availById.get(tid);
        return match ? `${match.team} (as ${match.user})` : tid;
      });
      const ok = await confirmOutward({
        verb: 'Grant Slack access',
        title: 'Let this agent act as you in Slack?',
        danger: true,
        where: names.join(', '),
        what: 'Read your Slack channels and DMs, search messages, mark messages unread, and post as you. Personal channel rules in MCP can allow posts without asking.',
        who: 'Actions appear under your own Slack identity in the workspace(s) above.',
      });
      if (!ok || destroyed || mySave !== saveSeq || id !== agentId || saving) return;
    }
    saving = true;
    try {
      const updated = await api.put<PersonalAgentSlackGrant>(`/personal-agents/${encodeURIComponent(id)}/slack-as-me`, { teams: nextTeams });
      if (destroyed || mySave !== saveSeq || id !== agentId) return;
      ++loadSeq;
      loading = false;
      grant = updated;
      picked = [...updated.teams];
      toasts.success(picked.length ? 'This agent can now act as you in Slack' : 'This agent can no longer act as you in Slack');
    } catch (e) {
      if (!destroyed && mySave === saveSeq && id === agentId) toasts.error('Couldn’t save the Slack permission', loadErrorText(e));
    } finally {
      if (!destroyed && mySave === saveSeq && id === agentId) saving = false;
    }
  }
</script>

<section class="pa-panel" aria-labelledby="{uid}-h" data-testid="agent-slack-as-me">
  <h2 id="{uid}-h">Can act as me in Slack</h2>
  <p class="hint">
    Lets this agent use your Slack identity in the workspaces you tick: read your channels and DMs, search, mark messages
    unread, and post as you. Posts ask unless you allow that account and channel in MCP. Off by default.
  </p>
  <LoadState what="the Slack permission" {loading} error={loadError} variant="compact" rows={1} onretry={() => void load()}>
    {#if grant && !grant.is_owner}
      <p class="hint">Only this agent’s owner can change it. {grant.teams.length ? `Allowed in ${plural(grant.teams.length, 'Slack workspace')}.` : 'Not allowed.'}</p>
    {:else if grant && grant.available.length === 0}
      <p class="hint">
        Connect a Slack workspace first:
        <button class="link" onclick={() => router.go('settings/channels')}>Settings → Channels → Act as me in Slack</button>.
      </p>
    {:else if grant}
      <ul class="teams">
        {#each grant.available as t (t.team_id)}
          <li>
            <label class="chk">
              <input type="checkbox" checked={pickedSet.has(t.team_id)} disabled={saving}
                onchange={(e) => toggle(t.team_id, (e.currentTarget as HTMLInputElement).checked)} />
              {t.team} <span class="meta">as {t.user}</span>
            </label>
          </li>
        {/each}
      </ul>
      <div class="actions">
        {#if dirty && !saving}<span class="meta">Unsaved</span>{/if}
        <button class="btn primary small" disabled={!dirty || saving} onclick={() => void save()}>{saving ? 'Saving…' : 'Save Slack permission'}</button>
      </div>
    {/if}
  </LoadState>
</section>

<style>
  .pa-panel { border: 1px solid var(--border); background: var(--surface); border-radius: var(--radius-m); padding: 12px 14px; color: var(--text); min-width: 0; }
  .pa-panel h2 { margin: 0 0 6px; font-size: var(--fs-l); font-weight: 600; }
  .hint { color: var(--text-dim); font-size: var(--fs-s); margin: 0 0 8px; }
  .teams { list-style: none; margin: 0 0 8px; padding: 0; display: flex; flex-direction: column; gap: 4px; }
  .chk { display: flex; align-items: center; gap: 6px; font-size: var(--fs-m); }
  .meta { color: var(--text-dim); font-size: var(--fs-s); }
  .actions { display: flex; justify-content: flex-end; align-items: center; gap: 8px; flex-wrap: wrap; }
  .link { border: 0; background: none; padding: 0; font: inherit; font-size: var(--fs-s); color: var(--accent-text); cursor: pointer; }
  .link:hover { text-decoration: underline; }
</style>
