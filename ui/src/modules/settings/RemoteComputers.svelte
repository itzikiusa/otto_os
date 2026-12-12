<script lang="ts">
  import { tick } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { daemonOrigin } from '../../lib/api/client';
  import { phoneApi } from '../../lib/api/phone';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { openExternal } from '../../lib/external';
  import { loadErrorText } from '../../lib/loadError';
  import { lsGet, lsSet } from '../../lib/storage';
  import { auth } from '../../lib/stores/auth.svelte';
  import { phoneDevice } from '../../lib/stores/phoneDevice.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { sectionLabel } from './sections';
  import { parseRemote, remoteLabels, remoteSuggestion, savedRemotes, tailnetMacs } from './remoteComputer';
  import SectionIntro from './SectionIntro.svelte';
  import SettingsGroup from './SettingsGroup.svelte';

  // Also usable before signing in or while the daemon is offline. In that
  // mode show just the address field, never account history or tailnet data.
  let { onclose }: { onclose?: () => void } = $props();
  const current = daemonOrigin();
  const key = $derived(!onclose && auth.me && !auth.isImpersonating ? `otto.remoteComputers:${current}:${auth.me.id}` : null);
  let address = $state('');
  const target = $derived(parseRemote(address, current));
  const suggestion = $derived(remoteSuggestion(address, current));
  let labels = $state<Record<string, string>>({});
  let error = $state('');
  let field: HTMLInputElement;
  let saved = $state<string[]>([]);
  let peers = $state<string[]>([]);
  let loading = $state(false);
  let loadError = $state('');
  let emptyText = $state('');

  $effect(() => {
    const owner = key;
    const refresh = () => {
      const origins = savedRemotes(owner && lsGet(owner), current);
      saved = origins;
      labels = remoteLabels(owner && lsGet(owner + '.labels'), origins);
    };
    refresh();
    address = '';
    error = '';
    peers = [];
    loading = false;
    loadError = emptyText = '';
    if (!owner) return;
    function changed(e: StorageEvent): void {
      if (e.key === owner || e.key === owner + '.labels' || e.key === null) refresh();
    }
    window.addEventListener('storage', changed);
    return () => window.removeEventListener('storage', changed);
  });

  async function loadPeers(): Promise<void> {
    const owner = key;
    if (!owner || loading) return;
    loading = true;
    loadError = '';
    try {
      await phoneDevice.ensure();
      if (owner !== key || phoneDevice.isPairedPhone) return;
      const status = await phoneApi.status();
      if (owner !== key) return;
      peers = tailnetMacs(status, current);
      loadError = status.error ?? '';
      emptyText = !status.installed
        ? 'Tailscale isn’t installed on the Mac running Otto. Install it there or enter an HTTPS address above.'
        : !status.logged_in
          ? 'Sign in to Tailscale on the Mac running Otto, or enter an HTTPS address above.'
          : 'No other online Macs with a Tailscale name.';
    } catch (e) {
      if (owner === key) loadError = loadErrorText(e);
    } finally {
      if (owner === key) loading = false;
    }
  }

  function store(owner: string, entries: string[]): void {
    const value = JSON.stringify(entries);
    lsSet(owner, value);
    if (lsGet(owner) === value) saved = entries;
    else toasts.error('Couldn’t update saved computers', 'Allow storage on this device and try again.');
  }

  function saveLabels(owner: string, entries: Record<string, string>): void {
    const name = owner + '.labels';
    const value = JSON.stringify(entries);
    lsSet(name, value);
    if (lsGet(name) === value) labels = entries;
    else toasts.error('Couldn’t save computer names', 'Allow storage on this device and try again.');
  }

  async function rename(origin: string): Promise<void> {
    const owner = key;
    if (!owner) return;
    const name = await confirmer.promptText(origin, {
      title: 'Name this computer on this device', confirmLabel: 'Save', allowEmpty: true,
      initial: labels[origin] ?? '', placeholder: 'Leave blank to use the address',
      validate: (s) => s.length > 64 ? 'Use up to 64 characters.' : null,
    });
    if (name == null || key !== owner || !saved.includes(origin)) return;
    saveLabels(owner, { ...labels, [origin]: name.trim() });
  }

  async function connect(raw: string): Promise<void> {
    const { origin, error: problem } = parseRemote(raw, current);
    if (!origin) {
      error = problem;
      field.focus();
      return;
    }
    error = '';
    if (onclose) {
      void openExternal(origin);
      onclose();
      return;
    }
    const owner = key;
    const { value, remember } = await confirmer.choose(
      `Open ${origin} in a new browser tab?\n\nSign in separately there. This window stays connected to ${current}.`,
      {
        title: 'Connect to another Otto?',
        options: [{ label: 'Open in browser', value: 'open', kind: 'primary' }],
        checkboxLabel: owner && !saved.includes(origin) ? 'Save this address on this device' : undefined,
      },
    );
    if (value !== 'open' || owner !== key) return;
    // The other Otto serves its own UI and authenticates directly. Never
    // repoint the current API client, preflight a saved host or pass a bearer.
    void openExternal(origin);
    if (remember && owner && !saved.includes(origin)) store(owner, [origin, ...saved]);
  }

  async function forget(origin: string): Promise<void> {
    const owner = key;
    if (!owner || !(await confirmer.ask(`Remove ${origin} from this device’s list? Its sessions stay open.`, {
      title: 'Forget computer?', confirmLabel: 'Forget',
    })) || owner !== key) return;
    store(owner, saved.filter((item) => item !== origin));
    if (!saved.includes(origin)) saveLabels(owner, remoteLabels(JSON.stringify(labels), saved));
    await tick();
    field.focus();
  }
</script>

{#snippet addressForm()}
  <form onsubmit={(event) => { event.preventDefault(); void connect(address); }}>
    <label for="remote-address">Otto address</label>
    <div class="connect">
      <input id="remote-address" class="input" dir="ltr" inputmode="url" autocomplete="off"
        autocapitalize="off" spellcheck="false" placeholder="https://studio.example.com"
        bind:this={field} bind:value={address} oninput={() => (error = '')}
        aria-invalid={!!error} aria-describedby={error ? 'remote-error' : 'remote-help'} />
      <button class="btn primary" type="submit" disabled={!address.trim()}>{onclose ? 'Open in browser' : 'Review address…'}</button>
    </div>
    {#if suggestion}
      <button class="btn suggestion" type="button" onclick={() => {
        address = suggestion ?? address;
        error = '';
        field.focus();
      }}>Use <bdi dir="ltr">{suggestion}</bdi></button>
    {/if}
    {#if error}
      <p class="problem" id="remote-error" use:announceShown={{ text: error, assertive: true }}>{error}</p>
    {/if}
    <p id="remote-help">
      {#if onclose && target.origin}
        Sign in separately at <bdi dir="ltr">{target.origin}</bdi>. This window stays open.
      {:else}
        On the other Mac, copy the HTTPS address from Settings → Phone access, or use its configured HTTPS address.
      {/if}
    </p>
  </form>
{/snippet}

{#if onclose}
  <Modal title="Connect to another Otto" {onclose}>
    {@render addressForm()}
  </Modal>
{:else}
<div class="settings-section">
  <PageHeader title={sectionLabel('remote-computers')} />
  <PageBody width="readable">
    <SectionIntro>
      This window uses <bdi dir="ltr">{current}</bdi>. Open another computer’s Otto in a separate browser tab.
    </SectionIntro>
    <SettingsGroup>
      {@render addressForm()}
      {#if key && !phoneDevice.isPairedPhone}
        {#key key}
          <details ontoggle={(event) => { if (event.currentTarget.open) void loadPeers(); }}>
            <summary>Find a Mac on Tailscale</summary>
            <LoadState what="Tailscale devices" variant="compact" {loading} error={loadError} empty={!peers.length} onretry={loadPeers}>
              {#snippet emptyView()}<p>{emptyText}</p>{/snippet}
              <p>Online in Tailscale. You’ll still need Otto running on that Mac and a separate sign-in.</p>
              <select class="input" dir="ltr" aria-label="Online Macs" value={peers.includes(address) ? address : ''} onchange={(event) => {
                address = event.currentTarget.value;
                error = '';
                field.focus();
              }}>
                <option value="" disabled>Choose a Mac…</option>
                {#each peers as peer (peer)}
                  <option value={peer}>{peer}</option>
                {/each}
              </select>
            </LoadState>
          </details>
        {/key}
      {/if}
    </SettingsGroup>
    {#if saved.length}
      <SettingsGroup title="Saved computers" role="list" aria-label="Saved computers">
        {#each saved as origin (origin)}
          <div class="computer" role="listitem">
            <button class="open" onclick={() => void connect(origin)}>
              <Icon name="external" size={14} />
              <span>{#if labels[origin]}<strong>{labels[origin]}</strong>{/if}<bdi dir="ltr">{origin}</bdi></span>
            </button>
            <button class="btn" aria-label="Rename {origin}" onclick={() => void rename(origin)}>Name</button>
            <button class="icon-btn" title="Forget {origin}" aria-label="Forget {origin}" onclick={() => void forget(origin)}>
              <Icon name="x" size={14} />
            </button>
          </div>
        {/each}
      </SettingsGroup>
    {/if}
  </PageBody>
</div>
{/if}

<style>
  form {
    display: grid;
    gap: 8px;
    min-inline-size: 0;
  }
  .connect, .computer, .open {
    display: flex;
    align-items: center;
    gap: 8px;
    min-inline-size: 0;
  }
  .connect {
    flex-wrap: wrap;
  }
  .connect input {
    flex: 1 1 220px;
    min-inline-size: 0;
  }
  summary {
    color: var(--text);
    cursor: pointer;
    font-size: var(--fs-s);
  }
  details p, select {
    margin-block-start: 8px;
  }
  select {
    max-inline-size: 100%;
  }
  p {
    margin: 0;
    color: var(--text-dim);
    font-size: var(--fs-s);
    line-height: 1.45;
  }
  .problem {
    color: var(--danger);
  }
  bdi {
    overflow-wrap: anywhere;
  }
  .open {
    flex: 1;
    padding: 0;
    background: none;
    border: none;
    text-align: start;
    color: var(--accent-text);
    cursor: pointer;
    font: inherit;
  }
  .open span, .suggestion {
    min-inline-size: 0;
    overflow-wrap: anywhere;
    white-space: normal;
  }
  .open strong { display: block; color: var(--text); }
  .suggestion { block-size: auto; flex-wrap: wrap; }
  @media (max-width: 640px) {
    .connect { flex-direction: column; align-items: stretch; }
    .connect input { flex: none; }
    .connect :is(input, button), select, summary, .computer button { min-block-size: 44px; }
    .computer { flex-wrap: wrap; }
    .open { flex-basis: 100%; }
  }
  .open:hover bdi {
    text-decoration: underline;
  }
  @media (pointer: coarse) {
    .open, .computer button {
      min-block-size: var(--hit-min);
      min-inline-size: var(--hit-min);
    }
  }
</style>
