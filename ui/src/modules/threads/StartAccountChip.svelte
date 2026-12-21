<script lang="ts">
  // The start composer's account chip (RuntimeStartComposer, beside the agent
  // chip): which login the new thread's agent signs in with — the CLI's default,
  // a named account (Settings › Agent accounts, sent as `meta.account_id`), or a
  // custom provider grouped as an account under this provider (e.g. `claude-work`
  // under `claude`). Shown while the provider has a named or custom account.
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { accountProvidersFor, displayProvider, providerReadiness } from '../../lib/providers';
  import { readStartAccount, startPickStore, writeStartAccount } from '../../lib/startPick';
  import { auth } from '../../lib/stores/auth.svelte';
  import { providerAccounts, refreshProviderAccounts } from '../../lib/stores/providerAccounts.svelte';
  import { harnessLabel } from './threadsHelpers';

  const CUSTOM_PREFIX = 'provider:';

  let {
    provider = $bindable(''), defaultProvider, initialAccount,
    hidden,
    disabled,
    value = $bindable(''),
    onchange,
  }: {
    provider: string;
    defaultProvider?: string;
    initialAccount?: string;
    hidden: boolean;
    disabled: boolean;
    value?: string;
    onchange: () => void;
  } = $props();

  const parent = $derived(displayProvider(provider, auth.meta));
  const isCustomAccount = $derived(provider !== parent);
  const accounts = $derived(hidden ? [] : providerAccounts().filter((a) => a.provider === parent));
  const customAccounts = $derived(hidden ? [] : accountProvidersFor(parent, auth.meta));
  let picks = $state<Record<string, string>>({});
  refreshProviderAccounts(); // each composer open: an account added in Settings since shows up
  $effect(() => {
    if (hidden) {
      value = '';
      return;
    }
    if (isCustomAccount) {
      // Custom-provider account owns its own auth/config; never attach a
      // built-in subscription `account_id` to it.
      picks[parent] = `${CUSTOM_PREFIX}${provider}`;
      value = '';
      return;
    }
    const seed = defaultProvider === parent ? initialAccount : undefined;
    const raw = picks[parent] ?? seed ?? readStartAccount(startPickStore(), parent);
    if (raw.startsWith(CUSTOM_PREFIX)) {
      const slug = raw.slice(CUSTOM_PREFIX.length);
      if (customAccounts.includes(slug) && providerReadiness(slug).available) {
        provider = slug;
        value = '';
        return;
      }
      value = '';
      return;
    }
    // The account response may still be in flight or offline. Sending
    // without the saved id would silently run under a different login.
    value = raw;
  });

  const name = $derived(
    isCustomAccount
      ? provider
      : accounts.find((a) => a.id === value)?.label ?? (value ? 'Saved account' : 'Default login'),
  );

  function pickAccount(id: string): void {
    const changed = value !== id || provider !== parent;
    if (!changed) return;
    provider = parent;
    value = id;
    picks[parent] = id;
    onchange();
    writeStartAccount(startPickStore(), parent, id);
  }

  function pickCustom(slug: string): void {
    const changed = provider !== slug || value !== '';
    if (!changed) return;
    provider = slug;
    value = '';
    picks[parent] = `${CUSTOM_PREFIX}${slug}`;
    onchange();
    writeStartAccount(startPickStore(), parent, `${CUSTOM_PREFIX}${slug}`);
  }

  function open(e: MouseEvent): void {
    refreshProviderAccounts();
    const items = [
      { label: 'Default login', checked: !isCustomAccount && value === '', action: () => pickAccount('') },
      ...accounts.map((a) => ({ label: a.label, checked: !isCustomAccount && a.id === value, action: () => pickAccount(a.id) })),
      ...(customAccounts.length > 0 && accounts.length > 0 ? [{ separator: true as const }] : []),
      ...customAccounts.map((slug) => {
        const ready = providerReadiness(slug);
        return {
          label: slug,
          checked: provider === slug,
          disabled: !ready.available,
          action: () => pickCustom(slug),
        };
      }),
    ];
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }
</script>

{#if !hidden && (accounts.length > 0 || customAccounts.length > 0 || value || isCustomAccount)}
  <button
    type="button"
    class="nt-account"
    aria-haspopup="menu"
    aria-label="{harnessLabel(parent)} account: {name}"
    title="The {harnessLabel(parent)} login the thread signs in with"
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
