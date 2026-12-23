<script lang="ts">
  // "Fill gaps": an agent looks for what the reader could not tell. Off until
  // the person starts it; what it proposes is a draft, checked against the
  // code, and changes nothing until it is accepted.
  import AgentChip from '../../../lib/components/AgentChip.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { api } from '../../../lib/api/client';
  import type { RepoCollection, RepoProposal } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { plural } from '../../../lib/plural';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { toastError } from '../../../lib/toastError';
  import { toasts } from '../../../lib/toast.svelte';
  import RepoPlace from './RepoPlace.svelte';
  import { repoBase } from './repoLinks.svelte';
  import { parsePlace } from './repoModel';

  interface Props { data: RepoCollection; onchanged: () => void }
  let { data, onchanged }: Props = $props();

  const gaps = $derived(data.gaps);
  const canEdit = $derived(apiClient.home.canEdit);
  const good = $derived(gaps.proposals.filter((p) => !p.problems.length));
  let dropped = $state.raw<ReadonlySet<string>>(new Set());
  const accepted = $derived(good.filter((p) => !dropped.has(p.id)));
  let busy = $state(false);

  const PART: Record<RepoProposal['part'], string> = { request: 'Body', response: 'Response', auth: 'Login' };
  const url = (tail = ''): string => `${repoBase(apiClient.wsId() ?? '')}/collections/${encodeURIComponent(data.collection_id)}/repo/gaps${tail}`;

  async function run(what: string, work: () => Promise<unknown>): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      await work();
      onchanged();
    } catch (e) {
      toastError(what, e);
    } finally {
      busy = false;
    }
  }
  async function start(): Promise<void> {
    const ok = await confirmer.ask(
      `An agent reads ${data.name} and proposes the missing parts of ${plural(gaps.open, 'request')}. It uses your agent account. It sends no request, and nothing changes until you accept what it proposes.`,
      { title: 'Fill gaps', confirmLabel: 'Start agent', danger: false },
    );
    if (ok) await run('Couldn’t start the agent', () => api.post(url(), {}));
  }
  const stop = (): Promise<void> => run('Couldn’t stop the agent', () => api.del(url()));
  async function discard(): Promise<void> {
    const ok = await confirmer.ask(`Throw away ${plural(gaps.proposals.length, 'proposal')}? The collection stays as it is.`, { title: 'Throw away the draft', confirmLabel: 'Discard draft', danger: true });
    if (ok) await run('Couldn’t throw the draft away', () => api.del(url()));
  }
  async function accept(): Promise<void> {
    const ids = accepted.map((p) => p.id);
    await run('Couldn’t accept the draft', async () => {
      const done = await api.post<{ accepted: number }>(url('/accept'), { ids });
      toasts.success(`${plural(done.accepted, 'part')} added`, 'They stay marked as coming from an agent.');
    });
  }
  function toggle(id: string): void {
    const next = new Set(dropped);
    if (!next.delete(id)) next.add(id);
    dropped = next;
  }
</script>

{#if gaps.status !== 'off' || (gaps.open && canEdit)}
  <section class="gaps" aria-label="Fill gaps">
    {#if gaps.status === 'running'}
      <div class="line">
        <span class="spinner" aria-hidden="true"></span>
        <span class="grow">An agent{gaps.provider ? ` (${gaps.provider})` : ''} is reading the code for what is missing.</span>
        {#if gaps.session_id}<button class="btn small" onclick={() => ws.navigateToSession(gaps.session_id ?? '')}>Open session</button>{/if}
        {#if canEdit}<button class="btn small" onclick={() => void stop()} disabled={busy}>Stop</button>{/if}
      </div>
    {:else if gaps.status === 'draft'}
      <div class="line">
        <AgentChip />
        <span class="grow">Proposed{gaps.provider ? ` by ${gaps.provider}` : ''}: {plural(gaps.proposals.length, 'part')}. {good.length} fit the code. Nothing is applied yet.</span>
        {#if canEdit}
          <button class="btn small" onclick={() => void discard()} disabled={busy}>Discard…</button>
          <button class="btn small primary" onclick={() => void accept()} disabled={busy || !accepted.length}>Accept {accepted.length}</button>
        {/if}
      </div>
      <ul>
        {#each gaps.proposals as p (p.id)}
          <li class:bad={p.problems.length > 0}>
            <label>
              <input type="checkbox" checked={!p.problems.length && !dropped.has(p.id)} disabled={!canEdit || p.problems.length > 0} onchange={() => toggle(p.id)} />
              <span class="mono ellipsis" dir="ltr" title={p.key}>{p.key}</span>
            </label>
            <span>{PART[p.part]}{#if p.type_name}: <code>{p.type_name}</code>{/if}</span>
            <span class="places">{#each p.evidence as at (at)}{@const place = parsePlace(at)}<RepoPlace root={data.root_path} file={place.file} line={place.line} />{/each}</span>
            {#each p.problems as problem (problem)}<span class="problem"><Icon name="warning" size={12} />{problem}</span>{/each}
            <details><summary>Show</summary><pre dir="ltr">{JSON.stringify(p.value, null, 2)}</pre></details>
          </li>
        {/each}
      </ul>
    {:else}
      <div class="line">
        <Icon name={gaps.status === 'failed' ? 'warning' : 'sparkle'} size={14} />
        <span class="grow">
          {#if gaps.status === 'failed'}The agent did not finish{gaps.error ? `: ${gaps.error}` : '.'}
          {:else}{plural(gaps.open, 'request')} {gaps.open === 1 ? 'has' : 'have'} a part Otto could not read. An agent can look for it.{/if}
        </span>
        {#if canEdit && gaps.open}<button class="btn small" onclick={() => void start()} disabled={busy}>Fill gaps…</button>{/if}
      </div>
    {/if}
  </section>
{/if}

<style>
  .gaps { margin-block: 8px 12px; border: 1px solid var(--border); border-radius: var(--radius-m); font-size: var(--fs-s); }
  .line { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; padding: 8px 12px; }
  .grow { flex: 1 1 240px; min-inline-size: 0; overflow-wrap: anywhere; }
  ul { list-style: none; margin: 0; padding: 0; max-block-size: 360px; overflow-y: auto; }
  li { display: grid; gap: 4px; padding: 8px 12px; border-block-start: 1px solid var(--separator); }
  li.bad label { color: var(--text-dim); }
  label { display: flex; align-items: center; gap: 8px; min-inline-size: 0; }
  code, pre { font-family: var(--font-mono); font-size: var(--fs-xs); }
  pre { margin: 6px 0 0; max-block-size: 240px; overflow: auto; }
  summary { cursor: pointer; color: var(--text-dim); }
  .places { display: flex; flex-wrap: wrap; gap: 4px 12px; min-inline-size: 0; }
  .problem { display: flex; align-items: center; gap: 6px; color: var(--warning); }
  @media (max-width: 640px), (pointer: coarse) { .line button { min-block-size: 44px; } }
</style>
