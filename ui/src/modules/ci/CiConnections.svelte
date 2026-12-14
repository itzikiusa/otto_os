<script lang="ts">
  import { dialogFocusReturn } from '../../lib/dialogFocus';
  import Modal from '../../lib/components/Modal.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import type { CiEntry, CiDialog } from './providers';

  let { request, entries, editable, onchange, onclose }: {
    request: CiDialog;
    entries: CiEntry[];
    editable: CiEntry[];
    onchange(): void;
    onclose(): void;
  } = $props();

  // The provider form replaces a temporary loading sheet. Its own Modal
  // can only remember a control in that detached sheet. Retain the original
  // trigger across the swap, without taking focus from another destination.
  const returnToTrigger = dialogFocusReturn();
  function close() {
    onclose();
    queueMicrotask(() => {
      if (document.activeElement === document.body) returnToTrigger();
    });
  }

  // Choosing a target opens its own dialog without activating its console.
  let picked = $state.raw<CiDialog>();
  const target = $derived(picked ?? request);
  const provider = $derived(target.provider);
  const Form = $derived(provider && lazyComponent(provider.dialog));
  let filter = $state('');
  const results = $derived(editable.filter(e =>
    [e.label, e.provider.label, e.connection.environment].join(' ').toLowerCase().includes(filter.trim().toLowerCase()),
  ));
</script>

{#if provider && Form?.component}
  <Form.component connections={entries.filter(e => e.provider.id === provider.id).map(e => e.connection)}
    startAdding={target.adding} editId={target.editId} {onchange} onclose={close} />
{:else}
  <Modal title={provider ? provider.label + ' connections' : 'Edit connection'} onclose={close}>
    {#if Form}
      <LoadState variant="compact" what="the connection form" empty loading={!Form.error} error={Form.error} onretry={Form.retry} />
    {:else}
      <input class="input" type="search" dir="auto" aria-label="Filter connections" placeholder="Filter by name or provider" bind:value={filter} />
      <ul aria-label="Saved connections">
        {#each results as { provider: p, connection: c, label } (p.id + '/' + c.id)}
          <li>
            <button type="button" onclick={() => (picked = { provider: p, editId: c.id })}>
              <Icon name={p.icon} size={16} />
              <span><bdi>{label ?? c.name}</bdi><small>{p.label}{c.environment && label === c.name ? ' · ' + c.environment : ''}</small></span>
              <Icon name="chevronRight" size={14} />
            </button>
          </li>
        {:else}
          <li class="muted">No matching connections</li>
        {/each}
      </ul>
    {/if}
  </Modal>
{/if}

<style>
  input { inline-size: 100%; }
  ul {
    margin: 8px 0 0;
    padding: 0;
    list-style: none;
    max-block-size: min(48vh, 400px);
    overflow-y: auto;
  }
  li button {
    display: flex;
    align-items: center;
    gap: 12px;
    text-align: start;
    inline-size: 100%;
    min-block-size: 44px;
    padding: 8px;
    background: none;
    border: 0;
    border-radius: var(--radius-m);
    color: var(--text);
    font: inherit;
    cursor: pointer;
  }
  li button:hover { background: var(--surface-2); }
  li button:focus-visible { outline-offset: -2px; }
  span { flex: 1; min-inline-size: 0; overflow-wrap: anywhere; }
  small, .muted { display: block; font-size: var(--fs-s); color: var(--text-dim); }
</style>
