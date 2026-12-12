<script lang="ts">
  // The start composer's account chip (RuntimeStartComposer, beside the agent
  // chip): which login the new thread's agent signs in with — the CLI's default
  // or a named account (Settings › Agent accounts), sent as `meta.account_id`. Shown
  // only while the provider has a named account; the last pick is kept per provider.
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { readStartAccount, startPickStore, writeStartAccount } from '../../lib/startPick';
  import { providerAccounts, refreshProviderAccounts } from '../../lib/stores/providerAccounts.svelte';
  import { harnessLabel } from './threadsHelpers';

  let { provider, hidden, disabled, value = $bindable(''), onchange }: { provider: string; hidden: boolean; disabled: boolean; value?: string; onchange: () => void } = $props();
  const accounts = $derived(hidden ? [] : providerAccounts().filter((a) => a.provider === provider));
  let picks = $state<Record<string, string>>({});
  refreshProviderAccounts(); // each composer open: an account added in Settings since shows up
  $effect(() => {
    const id = picks[provider] ?? readStartAccount(startPickStore(), provider);
    // The account response may still be in flight or offline. Sending
    // without the saved id would silently run under a different login.
    value = hidden ? '' : id;
  });
  const name = $derived(accounts.find((a) => a.id === value)?.label ?? (value ? 'Saved account' : 'Default login'));
  function pick(id: string): void {
    if (value === id) return;
    value = id;
    picks[provider] = id;
    onchange();
    writeStartAccount(startPickStore(), provider, id);
  }
  function open(e: MouseEvent): void {
    ctxMenu.showAt(e.currentTarget as HTMLElement, [
      { label: 'Default login', checked: value === '', action: () => pick('') },
      ...accounts.map((a) => ({ label: a.label, checked: a.id === value, action: () => pick(a.id) })),
    ], { align: 'end' });
  }
</script>

{#if !hidden && (accounts.length > 0 || value)}
  <button
    type="button"
    class="nt-account"
    aria-haspopup="menu"
    aria-label="{harnessLabel(provider)} account: {name}"
    title="The {harnessLabel(provider)} login the thread signs in with"
    data-testid="picker-account"
    {disabled}
    onclick={open}
  >
    <Icon name="user" size={14} />
    <span class="ellipsis">{name}</span>
  </button>
{/if}

<style>
  .nt-account {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    max-inline-size: 160px;
    block-size: 30px;
    padding-inline: 8px;
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
  }
  .nt-account:hover:not(:disabled) {
    background: var(--hover);
    color: var(--text);
  }
</style>
