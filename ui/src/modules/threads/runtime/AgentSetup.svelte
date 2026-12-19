<script lang="ts">
  import Modal from '../../../lib/components/Modal.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import ProviderIcon from '../../../lib/components/ProviderIcon.svelte';
  import { harnessLabel, sessionProviderSlug } from '../../../lib/providerRegistry';
  import { providerAccounts } from '../../../lib/stores/providerAccounts.svelte';
  import { runtimeDrafts } from '../../../lib/stores/runtimeDrafts.svelte';
  import { ACCESS } from './accessModes';
  import { effortName, pendingSetup, preparedInput, setupHistory, TRANSPORT, turnSetup } from './agentSetup';
  import { sameAgent } from './composerTarget';
  import { contextMeter } from './contextMeter';
  import { mcpServersSheet } from './mcpServersSheet.svelte';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import { runtimeViews } from './runtimeView.svelte';

  let { id, onclose }: { id: string; onclose: () => void } = $props();
  const session = $derived(runtimeThreads.get(id));
  const view = $derived(runtimeViews.projections[id]);
  const provider = $derived(sessionProviderSlug(session));
  const report = $derived(sameAgent(provider, view?.session, session) ? view.session : null);
  const caps = $derived(report?.capabilities ?? session?.capabilities);
  const meter = $derived(contextMeter(report ? view?.thread?.context_usage : null));
  let selectedId = $state<string | null>(null);
  const history = $derived(setupHistory(view?.turns ?? [], selectedId));
  const turn = $derived(history.selected);
  const loading = $derived(!!runtimeViews.loadingOlder[id]);
  const prepared = $derived(preparedInput(turn, view?.items ?? []));
  async function earlier() {
    if (!turn || loading) return;
    if (history.previous) {
      selectedId = history.previous.id;
      return;
    }
    // Hold this turn during the fetch, even if a new reply arrives.
    const before = turn.id;
    selectedId = before;
    if (view?.hasOlder && await runtimeViews.loadOlder(id) && selectedId === before) {
      const previous = setupHistory(runtimeViews.projections[id]?.turns ?? [], before).previous;
      if (previous) selectedId = previous.id;
    }
  }
  const draft = $derived(runtimeDrafts.peek(id));
  const changes = $derived(session && draft?.recovered && !draft.sending
    ? pendingSetup(session, draft, draft.plan, account, mode => ACCESS[mode].label) : []);
  function account(key: string): string {
    return key ? providerAccounts().find(a => a.id === key)?.label || 'Named account' : 'Default login';
  }
  function servers() {
    // Closing clears the reactive id passed through LazyMount.
    mcpServersSheet.open(id);
    onclose();
  }
</script>

<Modal title="Agent setup" width={500} {onclose}>
  <div class="setup" data-testid="agent-setup">
    {#if session}
      <div class="agent">
        <ProviderIcon provider={session.provider} size={22} />
        <div>
          <strong dir="auto">{harnessLabel(provider)}</strong>
          <div class="secondary" dir="auto">{TRANSPORT[session.provider]} · {account(session.meta?.account_id ?? '')}</div>
        </div>
      </div>
      <dl aria-label="Session settings">
        <dt>Folder</dt><dd class="path"><bdi dir="ltr">{session.cwd}</bdi></dd>
        <dt>Model</dt><dd><bdi>{session.model || 'Provider default'}</bdi></dd>
        <dt>Reasoning</dt><dd>{effortName(session.effort)}</dd>
        <dt>Access</dt><dd>{session.meta?.read_only ? 'Read-only' : ACCESS[session.access_mode]?.label ?? 'Not reported'}</dd>
        <dt>Context used</dt><dd>{meter?.text ?? 'Not reported'}</dd>
        {#if !turn && !selectedId}<dt>Latest turn</dt><dd>No turn recorded</dd>{/if}
      </dl>
      {#if turn}
        <section data-testid="agent-setup-input">
          <div class="turn-head">
            <h3 aria-live="polite">{turn === history.latest ? 'Latest turn' : 'Turn ' + turn.ordinal}{prepared ? ' · ' + prepared.delivery : ''}</h3>
            {#if history.previous || history.next || view?.hasOlder}
              <button class="icon-btn" type="button" aria-label="Previous turn" title="Previous turn"
                disabled={loading || (!history.previous && !view?.hasOlder)} onclick={earlier}>
                <Icon name="chevronLeft" size={14} />
              </button>
              <button class="icon-btn" type="button" aria-label="Next turn" title="Next turn"
                disabled={!history.next} onclick={() => selectedId = history.next === history.latest ? null : history.next?.id ?? null}>
                <Icon name="chevronRight" size={14} />
              </button>
            {/if}
          </div>
          {#if prepared}
            <dl>
              <dt>Agent</dt><dd><bdi>{harnessLabel(prepared.input.provider)} · {turnSetup(turn)}</bdi></dd>
              <dt>Mode</dt><dd>{session.meta?.read_only ? 'Read-only' : ACCESS[prepared.input.access_mode]?.label ?? 'Not reported'}{prepared.input.plan ? ' · Plan' : ''}</dd>
              <dt>Otto added</dt><dd>{prepared.additions}</dd>
            </dl>
            <div class="secondary">Covers the opening message only. The CLI can load other instructions at startup.</div>
          {:else}
            <dl><dt>Model and effort</dt><dd><bdi>{turnSetup(turn)}</bdi></dd></dl>
            <div class="secondary">{turn.origin === 'agent' ? 'The agent started this turn.' : 'No input details were saved for this turn.'}</div>
          {/if}
          <LoadState what="earlier turns" variant="compact" empty={loading || !!runtimeViews.olderError[id]}
            {loading} error={!history.previous && view?.hasOlder ? runtimeViews.olderError[id] : null} onretry={earlier} />
        </section>
      {:else if selectedId}
        <section>
          This turn is no longer loaded.
          <button type="button" class="btn small" onclick={() => selectedId = null}>Show latest</button>
        </section>
      {/if}
      {#if changes.length}
        <section data-testid="pending-agent-setup">
          <h3>Next message · unsent</h3>
          <dl>
            {#each changes as [name, value] (name)}
              <dt>{name}</dt><dd><bdi>{value}</bdi></dd>
            {/each}
          </dl>
        </section>
      {/if}
      <section>
        <h3>{session.status === 'closed' || session.status === 'dormant' ? 'Last known options' : 'Thread options'}</h3>
        <dl>
          <dt>Attachments</dt>
          <dd>{['Text', caps?.images && 'Images', caps?.files && 'PDFs'].filter(Boolean).join(' · ')}</dd>
          <dt>While working</dt><dd>{caps?.steer ? 'Queue or steer' : 'Queue'}</dd>
          <dt>Plan mode</dt><dd>{caps?.plan ? 'Available' : 'Unavailable'}</dd>
          {#if caps?.efforts?.length}
            <dt>Effort levels</dt><dd>{caps.efforts.map(effortName).join(' · ')}</dd>
          {/if}
        </dl>
      </section>
    {:else}
      <p>This thread is no longer available.</p>
    {/if}
  </div>
  {#snippet footer()}
    {#if session}<button type="button" class="btn" onclick={servers}>MCP servers…</button>{/if}
    <button type="button" class="btn primary" onclick={onclose}>Done</button>
  {/snippet}
</Modal>

<style>
  .setup { overflow-wrap: anywhere; font-size: var(--fs-m); }
  .agent { display: flex; align-items: center; gap: var(--sp-3); margin-block-end: var(--sp-4); }
  .secondary, dt { color: var(--text-dim); }
  .secondary { margin-block-start: var(--sp-1); font-size: var(--fs-s); }
  dl { display: grid; grid-template-columns: minmax(0, 32%) minmax(0, 1fr); gap: var(--sp-2) var(--sp-3); }
  dl, dd { margin: 0; }
  .path { font-family: var(--font-mono); font-size: var(--fs-s); user-select: text; }
  section { padding-block-start: var(--sp-3); margin-block-start: var(--sp-4); border-block-start: 1px solid var(--separator); }
  h3 { margin-block: 0 var(--sp-3); font-size: var(--fs-m); font-weight: 600; }
  .turn-head { display: flex; align-items: center; gap: var(--sp-2); margin-block-end: var(--sp-2); }
  .turn-head h3 { flex: 1; margin: 0; }
  @media (pointer: coarse) {
    .turn-head button { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); }
  }
</style>
