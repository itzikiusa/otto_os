<script lang="ts">
  // The active thread composer's account chip (beside RuntimeModelChip):
  // shows the login / custom-provider account the thread runs on (or will
  // switch to on the next message) and opens a menu to switch accounts mid-thread.
  import Icon from '../../../lib/components/Icon.svelte';
  import { api } from '../../../lib/api/client';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { accountProvidersFor, harnessLabel, providerReadiness } from '../../../lib/providers';
  import {
    type AccountQuotaSnapshot,
    type WorkspaceAccountPinPolicy,
  } from '../../../lib/providerSwitchAccounts';
  import {
    buildAccountSwitchMenuEntries,
    hydrateQuotaSnapshotFromServer,
  } from '../../../lib/providerSwitchSettingsHelpers';
  import { accountIsolationKey } from '../../../lib/providerSwitchHandoff';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { providerAccounts, refreshProviderAccounts } from '../../../lib/stores/providerAccounts.svelte';

  interface Props {
    /** Parent provider family (e.g. 'claude', 'codex'). */
    parent: string;
    /** Active or armed provider slug (e.g. 'claude' or 'claude-work'). */
    effectiveProvider: string;
    /** Active or armed subscription account id ('' = default login). */
    effectiveAccountId: string;
    /** Owning workspace ID so workspace account pin policy is enforced before arming (OT-04.07). */
    workspaceId?: string | null;
    disabled: boolean;
    onpickAccount: (accountId: string) => void;
    onpickCustom: (slug: string) => void;
  }

  let { parent, effectiveProvider, effectiveAccountId, workspaceId = null, disabled, onpickAccount, onpickCustom }: Props = $props();

  const isCustomAccount = $derived(effectiveProvider !== parent);
  const accounts = $derived(providerAccounts().filter((a) => a.provider === parent));
  const customAccounts = $derived(accountProvidersFor(parent, auth.meta));
  const visible = $derived(
    accounts.length > 0 || customAccounts.length > 0 || effectiveAccountId !== '' || isCustomAccount,
  );

  let pinPolicy = $state.raw<WorkspaceAccountPinPolicy | null>(null);
  let quotaSnapshots = $state.raw<Record<string, AccountQuotaSnapshot>>({});

  async function refreshAccountGovernance(): Promise<void> {
    if (workspaceId) {
      try {
        const pin = await api.get<{
          workspace_id: string;
          approved_account_ids: string[];
          allow_default_cli: boolean;
          enforce_strict: boolean;
        }>(`/workspaces/${encodeURIComponent(workspaceId)}/runtime-sessions/account-pins`);
        if (pin) {
          pinPolicy = {
            workspaceId: pin.workspace_id,
            approvedAccountIds: pin.approved_account_ids ?? [],
            allowDefaultCli: pin.allow_default_cli ?? true,
            enforceStrict: pin.enforce_strict ?? false,
          };
        }
      } catch {
        // Keep last loaded policy on transient failure.
      }
    }
    try {
      const rows = await api.get<Array<{
        provider: string;
        account_id?: string | null;
        label: string;
        freshness: string;
        remaining_pct?: number | null;
        last_successful_at_ms?: number | null;
        last_probe_error?: string | null;
      }>>('/runtime-sessions/accounts/quotas');
      if (Array.isArray(rows)) {
        const next: Record<string, AccountQuotaSnapshot> = { ...quotaSnapshots };
        for (const r of rows) {
          const key = accountIsolationKey(r.provider, r.account_id ?? undefined);
          next[key] = hydrateQuotaSnapshotFromServer(next[key], r);
        }
        quotaSnapshots = next;
      }
    } catch {
      // Preserve last successful quota readings on transient failure (OT-04.06).
    }
  }

  refreshProviderAccounts();
  $effect(() => {
    void workspaceId;
    void refreshAccountGovernance();
  });

  const label = $derived(
    isCustomAccount
      ? effectiveProvider
      : effectiveAccountId
        ? accounts.find((a) => a.id === effectiveAccountId)?.label ?? 'Named account'
        : 'Default login',
  );

  function open(e: MouseEvent): void {
    refreshProviderAccounts();
    void refreshAccountGovernance();
    const parentReady = providerReadiness(parent);
    const entries = buildAccountSwitchMenuEntries({
      parent,
      accounts,
      customAccounts: customAccounts.map((slug) => ({ slug, available: providerReadiness(slug).available })),
      effectiveProvider,
      effectiveAccountId,
      pinPolicy,
      quotaSnapshots,
      parentAvailable: !parentReady.checked || parentReady.available,
    });
    const nonCustom = entries.filter((x) => x.kind !== 'custom');
    const customEntries = entries.filter((x) => x.kind === 'custom');
    const toItem = (entry: (typeof entries)[number]): MenuItem => ({
      label: entry.label,
      checked: entry.checked,
      disabled: entry.disabled,
      action: () => {
        if (entry.disabled) return;
        if (entry.kind === 'custom') onpickCustom(entry.id);
        else onpickAccount(entry.id);
      },
    });
    const items: MenuItem[] = [
      ...nonCustom.map(toItem),
      ...(customEntries.length > 0 && accounts.length > 0 ? [{ separator: true as const }] : []),
      ...customEntries.map(toItem),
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
