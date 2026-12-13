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
  import { isTauri } from '../../lib/desktop';
  import { openExternal } from '../../lib/external';
  import { loadErrorText } from '../../lib/loadError';
  import { lsGet, lsSet } from '../../lib/storage';
  import { auth } from '../../lib/stores/auth.svelte';
  import { phoneDevice } from '../../lib/stores/phoneDevice.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { sectionLabel } from './sections';
  import { parseRemote, remoteFingerprint, remoteLabels, remoteSuggestion, savedComputers, serializeComputers, tailnetMacs, type SavedComputer } from './remoteComputer';
  import RemoteMcpConfig from './RemoteMcpConfig.svelte';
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
  let saved = $state<SavedComputer[]>([]);
  const canPair = $derived(!!key && isTauri && !phoneDevice.isPairedPhone);
  const paired = $derived(saved.some(item => item.origin === target.origin && item.fingerprint));
  let opening = $state('');
  let peers = $state<string[]>([]);
  let loading = $state(false);
  let loadError = $state('');
  let emptyText = $state('');

  $effect(() => {
    const owner = key;
    const refresh = () => {
      const entries = savedComputers(owner && lsGet(owner), current);
      saved = entries;
      labels = remoteLabels(owner && lsGet(owner + '.labels'), entries.map(item => item.origin));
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

  function store(owner: string, entries: SavedComputer[]): void {
    const value = serializeComputers(entries);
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
    if (name == null || key !== owner || !saved.some(item => item.origin === origin)) return;
    saveLabels(owner, { ...labels, [origin]: name.trim() });
  }

  // A pin is a public certificate digest. Never send local credentials, probe
  // saved machines on load, or retry a failed pin through the browser.
  async function openPaired(owner: string, origin: string, pinned?: string): Promise<void> {
    if (!canPair || opening) return;
    const read = () => savedComputers(lsGet(owner), current);
    const unchanged = (entries: SavedComputer[]) =>
      (entries.find(item => item.origin === origin)?.fingerprint ?? undefined) === pinned;
    const fingerprint = pinned ?? remoteFingerprint(await confirmer.promptText(
      `On the other Mac, copy the SHA-256 fingerprint from Settings → Daemon. Paste it here to verify ${origin} and remember it on this device. Sign in separately in the private window.`,
      {
        title: 'Verify this computer', confirmLabel: 'Pair and open',
        placeholder: 'SHA-256 certificate fingerprint',
        validate: value => remoteFingerprint(value) ? null : 'Paste all 64 hexadecimal characters, with or without colons.',
      },
    ));
    if (!fingerprint || key !== owner || !canPair) return;
    opening = origin;
    try {
      const { invoke } = await import('@tauri-apps/api/core');
      if (key !== owner || !canPair || !unchanged(read())) return;
      await invoke('open_remote_otto', { origin, fingerprint });
      // The command only succeeds after the pinned TLS handshake and first
      // page load. Preserve edits made in another window while connecting.
      const entries = read();
      if (!pinned && key === owner && unchanged(entries)) {
        store(owner, [{ origin, fingerprint }, ...entries.filter(item => item.origin !== origin)]);
      }
    } catch (e) {
      if (key === owner) error = `${origin} — ${loadErrorText(e)}`;
    } finally {
      opening = '';
    }
  }

  async function connect(raw: string, pair = false): Promise<void> {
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
    const entry = saved.find(item => item.origin === origin);
    if (owner && (pair || entry?.fingerprint)) {
      await openPaired(owner, origin, entry?.fingerprint ?? undefined);
      return;
    }
    const { value, remember } = await confirmer.choose(
      `Open ${origin} in a new browser tab?\n\nSign in separately there. This window stays connected to ${current}.`,
      {
        title: 'Connect to another Otto?',
        options: [{ label: 'Open in browser', value: 'open', kind: 'primary' }],
        checkboxLabel: owner && !entry ? 'Save this address on this device' : undefined,
      },
    );
    if (value !== 'open' || owner !== key) return;
    const entries = savedComputers(owner && lsGet(owner), current);
    const existing = entries.find(item => item.origin === origin);
    if (existing?.fingerprint) return;
    // The other Otto serves its own UI and authenticates directly. Never
    // repoint the current API client, preflight a saved host or pass a bearer.
    void openExternal(origin);
    if (remember && owner && !existing) store(owner, [{ origin, fingerprint: null }, ...entries]);
  }

  async function forget(origin: string): Promise<void> {
    const owner = key;
    const pinned = saved.find(item => item.origin === origin)?.fingerprint;
    if (!owner || !(await confirmer.ask(`Remove ${origin}${pinned ? ' and its saved fingerprint' : ''} from this device’s list? Open windows and sessions stay active.`, {
      title: 'Forget computer?', confirmLabel: 'Forget',
    })) || owner !== key) return;
    store(owner, savedComputers(lsGet(owner), current).filter(item => item.origin !== origin));
    if (!saved.some(item => item.origin === origin)) saveLabels(owner, remoteLabels(JSON.stringify(labels), saved.map(item => item.origin)));
    await tick();
    field.focus();
  }
</script>

{#snippet addressForm()}
  <form onsubmit={(event) => { event.preventDefault(); void connect(address, canPair); }}>
    <label for="remote-address">Otto address</label>
    <div class="connect">
      <input id="remote-address" class="input" dir="ltr" inputmode="url" autocomplete="off"
        autocapitalize="off" spellcheck="false" placeholder="https://studio.example.com"
        bind:this={field} bind:value={address} oninput={() => (error = '')}
        aria-invalid={!!error} aria-describedby={error ? 'remote-error' : 'remote-help'} />
      {#if canPair}
        <button class="btn primary" type="submit" disabled={!address.trim() || !!opening}>{paired ? 'Open paired Otto' : 'Pair and open…'}</button>
        {#if !paired}
          <button class="btn" type="button" disabled={!address.trim() || !!opening} onclick={() => void connect(address)}>Browser…</button>
        {/if}
      {:else}
        <button class="btn primary" type="submit" disabled={!address.trim()}>{onclose ? 'Open in browser' : 'Review address…'}</button>
      {/if}
    </div>
    {#if suggestion}
      <button class="btn suggestion" type="button" onclick={() => {
        address = suggestion ?? address;
        error = '';
        field.focus();
      }}>Use <bdi dir="ltr">{suggestion}</bdi></button>
    {/if}
    {#if opening}
      <p use:announceShown={`Verifying ${opening}…`}>Verifying <bdi dir="ltr">{opening}</bdi>…</p>
    {:else if error}
      <p class="problem" id="remote-error" use:announceShown={{ text: error, assertive: true }}>{error}</p>
    {/if}
    <p id="remote-help">
      {#if onclose && target.origin}
        Sign in separately at <bdi dir="ltr">{target.origin}</bdi>. This window stays open.
      {:else if canPair}
        Copy the HTTPS address and fingerprint from Settings → Daemon on the other Mac. For a browser connection, use an address your browser trusts.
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
      This window uses <bdi dir="ltr">{current}</bdi>.
      {#if canPair}
        Pair another Mac to open it in a private window and set up remote MCP.
      {:else}
        Open another computer’s Otto in a separate browser tab.
      {/if}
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
        {#each saved as { origin, fingerprint } (origin)}
          <div class="computer" role="listitem">
            <button class="open" disabled={!!opening || (!!fingerprint && !canPair)} onclick={() => void connect(origin)}>
              <Icon name="external" size={14} />
              <span>{#if labels[origin]}<strong>{labels[origin]}</strong>{/if}<bdi dir="ltr">{origin}</bdi></span>
              {#if fingerprint}<span class="chip ok" title="SHA-256 {fingerprint}">Paired</span>{/if}
            </button>
            {#if canPair && fingerprint}
              <RemoteMcpConfig {origin} {fingerprint} />
            {:else if canPair}
              <button class="btn" disabled={!!opening} onclick={() => void connect(origin, true)}>Pair…</button>
            {/if}
            <button class="btn" aria-label="Rename {origin}" onclick={() => void rename(origin)}>Name</button>
            <button class="icon-btn" disabled={!!opening} title="Forget {origin}" aria-label="Forget {origin}" onclick={() => void forget(origin)}>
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
    overflow-wrap: anywhere;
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
