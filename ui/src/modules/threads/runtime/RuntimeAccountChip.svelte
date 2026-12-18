<script lang="ts">
  // The active thread composer's account chip (beside RuntimeModelChip):
  // shows the login / custom-provider account the thread runs on (or will
  // switch to on the next message) and opens a menu to switch accounts mid-thread.
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { accountProvidersFor, harnessLabel, providerReadiness } from '../../../lib/providers';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { providerAccounts, refreshProviderAccounts } from '../../../lib/stores/providerAccounts.svelte';

  interface Props {
    /** Parent provider family (e.g. 'claude', 'codex'). */
    parent: string;
    /** Active or armed provider slug (e.g. 'claude' or 'claude-work'). */
    effectiveProvider: string;
    /** Active or armed subscription account id ('' = default login). */
    effectiveAccountId: string;
    disabled: boolean;
    onpickAccount: (accountId: string) => void;
    onpickCustom: (slug: string) => void;
  }

  let { parent, effectiveProvider, effectiveAccountId, disabled, onpickAccount, onpickCustom }: Props = $props();

  const isCustomAccount = $derived(effectiveProvider !== parent);
  const accounts = $derived(providerAccounts().filter((a) => a.provider === parent));
  const customAccounts = $derived(accountProvidersFor(parent, auth.meta));
  const visible = $derived(
    accounts.length > 0 || customAccounts.length > 0 || effectiveAccountId !== '' || isCustomAccount,
  );

  refreshProviderAccounts();

  const label = $derived(
    isCustomAccount
      ? effectiveProvider
      : effectiveAccountId
        ? accounts.find((a) => a.id === effectiveAccountId)?.label ?? 'Named account'
        : 'Default login',
  );

  function open(e: MouseEvent): void {
    refreshProviderAccounts();
    const items = [
      {
        label: 'Default login',
        checked: !isCustomAccount && effectiveAccountId === '',
        action: () => onpickAccount(''),
      },
      ...accounts.map((a) => ({
        label: a.label,
        checked: !isCustomAccount && effectiveAccountId === a.id,
        action: () => onpickAccount(a.id),
      })),
      ...(customAccounts.length > 0 && accounts.length > 0 ? [{ separator: true as const }] : []),
      ...customAccounts.map((slug) => {
        const ready = providerReadiness(slug);
        return {
          label: slug,
          checked: effectiveProvider === slug,
          disabled: !ready.available,
          action: () => onpickCustom(slug),
        };
      }),
    ];
    ctxMenu.showAt(e.currentTarget as HTMLElement, items, { align: 'end' });
  }
</script>

{#if visible}
  <button
    type="button"
    class="rt-account"
    aria-haspopup="menu"
    aria-label="{harnessLabel(parent)} account: {label}"
    title="Switch {harnessLabel(parent)} account for the next turn · {label}"
    data-testid="runtime-account"
    {disabled}
    onclick={open}
  >
    <Icon name="user" size={13} />
    <span class="ellipsis" dir="auto">{label}</span>
  </button>
{/if}

<style>
  .rt-account {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    min-inline-size: 0;
    max-inline-size: 150px;
    block-size: 28px;
    padding-inline: 6px;
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-s);
    cursor: pointer;
    flex-shrink: 1;
  }
  .rt-account:hover:not(:disabled) {
    background: var(--hover);
    color: var(--text);
  }
  .rt-account:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  @media (pointer: coarse) {
    .rt-account {
      block-size: calc(var(--hit-min) + 8px);
      min-inline-size: calc(var(--hit-min) + 8px);
    }
  }
  @container (max-inline-size: 380px) {
    :global(.th-page:not(.kb-tight)) .rt-account {
      padding-inline: 2px;
      font-size: var(--fs-xs);
    }
  }
</style>
