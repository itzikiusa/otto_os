<script lang="ts">
  import { tick } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { daemonOrigin } from '../../lib/api/client';
  import type { PhoneAccessStatus } from '../../lib/api/types';
  import TailscaleSetup from './TailscaleSetup.svelte';
  import { phoneApi } from '../../lib/api/phone';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { isDesktopApp } from '../../lib/desktop';
  import { openExternal } from '../../lib/external';
  import { newId } from '../../lib/id';
  import { loadErrorText } from '../../lib/loadError';
  import { lsGet, lsRemove, lsSet } from '../../lib/storage';
  import { auth } from '../../lib/stores/auth.svelte';
  import { phoneDevice } from '../../lib/stores/phoneDevice.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { sectionLabel } from './sections';
  import {
    createPerComputerDiagnosticsStore, detectTailscaleHostnameChange, findDuplicateComputerLabels,
    getSharedRemoteTransport, isTailscaleServe, parseRemote, remoteComputerKey, remoteDisplayName,
    remoteFingerprint, remoteLabels, remoteSuggestion, sameMachineIdentity, savedComputers,
    serializeComputers, shortFingerprint, tailnetDirect, tailnetMacs,
    type ComputerDiagnosticEntry, type MachineIdentity, type PerComputerDiagnosticsStore, type SavedComputer,
  } from '../../lib/remoteComputer';
  import RemoteAudienceRouter from './RemoteAudienceRouter.svelte';
  import RemoteMcpConfig from './RemoteMcpConfig.svelte';
  import SectionIntro from './SectionIntro.svelte';
  import SettingsGroup from './SettingsGroup.svelte';

  // Also usable before signing in or while the daemon is offline. In that
  // mode show just the address field, never account history or tailnet data.
  let { onclose }: { onclose?: () => void } = $props();
  const current = daemonOrigin();
  const key = $derived(!onclose && auth.me && !auth.isImpersonating ? remoteComputerKey(current, auth.me.id) : null);
  let address = $state('');
  const target = $derived(parseRemote(address, current));
  const suggestion = $derived(remoteSuggestion(address, current));
  let saved = $state.raw<SavedComputer[]>([]);
  let labels = $state<Record<string, string>>({});
  const duplicateLabels = $derived(findDuplicateComputerLabels(saved, labels));
  let error = $state('');
  let errorOrigin = $state('');
  const addressError = $derived(errorOrigin ? '' : error);
  let field: HTMLInputElement;
  let diagStore = $state<PerComputerDiagnosticsStore | null>(null);
  let diagnostics = $state.raw<Record<string, ComputerDiagnosticEntry>>({});
  let openDiagOrigin = $state('');
  const remoteTransport = getSharedRemoteTransport();
  let mismatchWarning = $state<string | null>(null);
  let mismatchCandidate = $state.raw<MachineIdentity | null>(null);
  const canPair = $derived(!!key && isDesktopApp && !phoneDevice.isPairedPhone);
  const paired = $derived(saved.some(item => item.origin === target.origin && item.fingerprint));
  const serve = $derived(!paired && isTailscaleServe(target.origin));
  let opening = $state('');
  let removing = $state(false);
  let forgottenProfile = $state('');
  let peers = $state.raw<string[]>([]);
  let setup = $state<PhoneAccessStatus | null>(null);
  const direct = $derived(setup?.logged_in ? tailnetDirect(setup, current) : []);
  let loading = $state(false);
  let loadError = $state('');
  let emptyText = $state('');
  const changedElsewhere = 'This computer changed in another window. Check the saved entry and try again.';
  // A different window may have removed the row while the request was pending.
  // Report that failure without marking an unrelated address draft invalid.
  const missingRowError = $derived.by(() => {
    if (!error || !errorOrigin || saved.some(item => item.origin === errorOrigin)) return '';
    return error === changedElsewhere ? `${errorOrigin} — ${error}` : error;
  });

  function refreshSaved(owner: string | null) {
    forgottenProfile = '';
    const entries = savedComputers(owner && lsGet(owner), current);
    saved = entries;
    labels = remoteLabels(owner && lsGet(owner + '.labels'), entries.map(item => item.origin));
    if (owner) {
      diagStore = createPerComputerDiagnosticsStore(owner + '.diagnostics');
      diagnostics = diagStore.all(entries.map(item => item.origin));
    } else {
      diagStore = null;
      diagnostics = {};
    }
  }
  function recordDiag(origin: string, update: Partial<Omit<ComputerDiagnosticEntry, 'origin'>>): void {
    if (!diagStore) return;
    diagStore.record(origin, { ...update, lastCheckedAt: new Date().toISOString() });
    diagnostics = diagStore.all(saved.map(item => item.origin));
  }
  function clearDiag(origin: string): void {
    if (!diagStore) return;
    diagStore.clear(origin);
    diagnostics = diagStore.all(saved.map(item => item.origin));
  }
  function hostnameNoticeFor(origin: string) {
    if (!isTailscaleServe(origin) || peers.length !== 1) return null;
    const guide = detectTailscaleHostnameChange(origin, peers[0]);
    return guide.changed && !saved.some(s => s.origin === peers[0]) ? guide : null;
  }

  function identityFor(origin: string, fingerprint: string | null): MachineIdentity {
    return { machineId: origin, origin, fingerprint, label: labels[origin] || undefined };
  }
  function onMachineReconnect(verified: MachineIdentity): boolean {
    if (typeof remoteTransport === 'undefined' || !remoteTransport) return true;
    const res = remoteTransport.onReconnect(verified);
    if (res.switched || remoteTransport.guard.requiresReselection) {
      mismatchWarning = res.warning ?? remoteTransport.guard.mismatchWarning;
      mismatchCandidate = verified;
      return false;
    }
    mismatchWarning = null;
    mismatchCandidate = null;
    return true;
  }
  function confirmReselectMachine(target?: MachineIdentity | null): void {
    const chosen = target ?? mismatchCandidate;
    if (!chosen || typeof remoteTransport === 'undefined' || !remoteTransport) return;
    remoteTransport.reselect(chosen);
    mismatchWarning = null;
    mismatchCandidate = null;
  }

  $effect(() => {
    const owner = key;
    refreshSaved(owner);
    address = '';
    error = '';
    errorOrigin = '';
    setup = null;
    peers = [];
    loading = false;
    loadError = emptyText = '';
    if (!owner) return;
    function changed(e: StorageEvent): void {
      if (e.key === owner || e.key === owner + '.labels' || e.key === null) {
        refreshSaved(owner);
      } else if (e.key === owner + '.diagnostics' && diagStore) {
        diagnostics = diagStore.all(saved.map(item => item.origin));
      }
    }
    // OT-36.02: Enforce verified machine identity across reconnects so a
    // switched or unverified daemon pauses outgoing commands until reselected.
    const verifyActiveReconnect = (): void => {
      const active = remoteTransport.guard.activeIdentity;
      if (!active) return;
      void phoneApi.identity(active.origin)
        .then((verified) => {
          onMachineReconnect(verified);
        })
        .catch(() => {
          const paused = remoteTransport.markUnverifiedReconnect(
            `Couldn’t verify identity of ${active.label || active.origin} after reconnect.`,
          );
          mismatchWarning = paused.warning;
          mismatchCandidate = active;
        });
    };
    window.addEventListener('storage', changed);
    window.addEventListener('online', verifyActiveReconnect);
    window.addEventListener('otto:daemon-ready', verifyActiveReconnect);
    return () => {
      window.removeEventListener('storage', changed);
      window.removeEventListener('online', verifyActiveReconnect);
      window.removeEventListener('otto:daemon-ready', verifyActiveReconnect);
    };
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
      setup = status;
      peers = tailnetMacs(status, current);
      loadError = status.error ?? '';
      emptyText = !status.installed
        ? 'Tailscale isn’t installed on the Mac running Otto. Install it there or enter an HTTPS address above.'
        : !status.logged_in
          ? 'Sign in to Tailscale on the Mac running Otto, or enter an HTTPS address above.'
          : 'No other online Macs found. You can enter a Tailscale IP and listener port above.';
    } catch (e) {
      if (owner === key) loadError = loadErrorText(e);
    } finally {
      if (owner === key) loading = false;
    }
  }

  function store(owner: string, entries: SavedComputer[]): boolean {
    const value = serializeComputers(entries);
    lsSet(owner, value);
    if (lsGet(owner) === value) {
      saved = entries;
      window.dispatchEvent(new Event('otto:computers-changed'));
      return true;
    }
    toasts.error('Couldn’t update saved computers', 'Allow storage on this device and try again.');
    return false;
  }

  function saveLabels(owner: string, entries: Record<string, string>): void {
    const name = owner + '.labels';
    const value = JSON.stringify(entries);
    lsSet(name, value);
    if (lsGet(name) === value) {
      labels = entries;
      window.dispatchEvent(new Event('otto:computers-changed'));
    } else toasts.error('Couldn’t save computer names', 'Allow storage on this device and try again.');
  }

  async function rename(item: SavedComputer): Promise<void> {
    const owner = key;
    if (!owner || opening) return;
    const { origin } = item;
    const initial = labels[origin] ?? '';
    const name = await confirmer.promptText(origin, {
      title: 'Name this computer on this device', confirmLabel: 'Save', allowEmpty: true,
      initial, placeholder: 'Leave blank to use the address',
      validate: (s) => s.length > 64 ? 'Use up to 64 characters.' : null,
    });
    if (name == null || key !== owner || opening) return;
    // A storage event can arrive after the dialog closes. Merge into the
    // latest sibling names and never recreate a removed computer's alias.
    refreshSaved(owner);
    const latest = saved.find(entry => entry.origin === origin);
    if (!latest || latest.fingerprint !== item.fingerprint || latest.profile !== item.profile ||
        (labels[origin] ?? '') !== initial) {
      errorOrigin = '';
      error = changedElsewhere;
      await tick();
      field?.focus();
      return;
    }
    saveLabels(owner, { ...labels, [origin]: name.trim() });
  }

  // Reread after every asynchronous step. A different window may have
  // changed the pairing, forgotten this sign-in or replaced the computer.
  function currentEntries(owner: string, origin: string, previous?: SavedComputer): SavedComputer[] | null {
    if (key !== owner) return null;
    const entries = savedComputers(lsGet(owner), current);
    const item = entries.find(entry => entry.origin === origin);
    if (item?.fingerprint !== previous?.fingerprint || item?.profile !== previous?.profile) {
      error = changedElsewhere;
      return null;
    }
    return entries;
  }

  // A pin is a public certificate digest. Never send local credentials, probe
  // saved machines on load, or retry a failed pin through the browser.
  async function openPaired(owner: string, origin: string, previous?: SavedComputer, mode: 'saved' | 'private' | 'remember' = 'saved'): Promise<void> {
    if (!canPair || opening) return;
    const remember = { label: 'Remember sign-in on this Mac (macOS 14 or later)', checked: mode === 'remember' };
    const fingerprint = previous?.fingerprint ?? remoteFingerprint(await confirmer.promptText(
      `On the other Mac, copy the SHA-256 fingerprint from Settings → Daemon. Paste it here to verify ${origin}. Sign in separately. By default, the window is private.`,
      {
        title: 'Verify this computer', confirmLabel: 'Pair and open',
        placeholder: 'SHA-256 certificate fingerprint', checkbox: remember,
        validate: value => remoteFingerprint(value) ? null : 'Paste all 64 hexadecimal characters, with or without colons.',
      },
    ));
    if (!fingerprint) return;
    await openWindow(owner, origin, previous, fingerprint, remember.checked ? 'remember' : mode);
  }

  async function openWindow(owner: string, origin: string, previous: SavedComputer | undefined,
    fingerprint: string | null, mode: 'saved' | 'private' | 'remember'): Promise<void> {
    if (key !== owner || !canPair || opening) return;
    opening = origin;
    error = '';
    try {
      const { invoke } = await import('#desktop/core');
      if (!canPair || !currentEntries(owner, origin, previous)) return;
      const created = mode === 'remember' && !previous?.profile ? newId() : null;
      if (created) {
        // Avoid opening an unreachable persistent store when settings are
        // blocked or already full. No address or sign-in data in this probe.
        const probe = 'otto.storageCheck.' + created;
        const space = ' '.repeat(origin.length + 200);
        lsSet(probe, space);
        const writable = lsGet(probe) === space;
        lsRemove(probe);
        if (!writable) {
          error = 'Allow storage on this device to remember sign-in, or open privately.';
          return;
        }
      }
      const profile = mode === 'private' ? null : created ?? previous?.profile ?? null;
      const runOpen = async () => {
        if (fingerprint) await invoke('open_remote_otto', { origin, fingerprint, profile });
        else await invoke('open_tailscale_otto', profile ? { origin, profile } : { origin });
      };
      if (typeof remoteTransport !== 'undefined' && remoteTransport && typeof identityFor === 'function') {
        const machine = identityFor(origin, fingerprint);
        // Run reconnect identity verification when switching or re-opening a computer
        // so mismatched pins/origins trigger explicit reselection instead of silent dispatch.
        if (remoteTransport.guard.activeIdentity && !sameMachineIdentity(remoteTransport.guard.activeIdentity, machine)) {
          const allowed = onMachineReconnect(machine);
          if (!allowed) {
            error = mismatchWarning ?? 'Target computer changed. Reselect the intended computer first.';
            return;
          }
        } else if (remoteTransport.guard.requiresReselection) {
          mismatchWarning = remoteTransport.guard.mismatchWarning ?? 'Target computer changed after reconnect. Reselect the intended computer first.';
          mismatchCandidate = machine;
          error = mismatchWarning;
          return;
        } else if (!remoteTransport.guard.activeIdentity) {
          onMachineReconnect(machine);
        }
        await remoteTransport.dispatchMutation(
          { id: `open:${origin}:${Date.now()}`, target: machine, payload: { origin, profile } },
          async () => { await runOpen(); },
        );
      } else {
        await runOpen();
      }
      if (typeof recordDiag === 'function') {
        recordDiag(origin, { status: 'ok', lastError: null, note: fingerprint ? 'Verified SHA-256 TLS pin' : 'Verified Tailscale HTTPS' });
      }
      if (!created && (!fingerprint || previous?.fingerprint)) return;
      // Save only after verified navigation succeeds. Clean up an unlinked
      // new profile if the owner changed or the preference could not be saved.
      const entries = canPair && currentEntries(owner, origin, previous);
      const next = { origin, fingerprint, profile: profile ?? undefined };
      const stored = entries && store(owner, previous
        ? entries.map(item => item.origin === origin ? next : item)
        : [next, ...entries.filter(item => item.origin !== origin)]);
      if (created && !stored) await invoke('forget_remote_profile', { origin, fingerprint, profile: created });
    } catch (e) {
      if (key === owner) {
        const msg = loadErrorText(e);
        error = `${origin} — ${msg}`;
        if (typeof recordDiag === 'function') {
          const prevDiag = typeof diagStore !== 'undefined' ? diagStore?.get(origin) : undefined;
          recordDiag(origin, { status: 'error', lastError: msg, reconnectCount: (prevDiag?.reconnectCount ?? 0) + 1, note: 'Connection failed on this computer only.' });
        }
      }
    } finally {
      opening = '';
    }
  }

  async function signInOptions(item: SavedComputer, trigger: HTMLButtonElement): Promise<void> {
    const owner = key;
    if (!owner || !canPair || opening || (!item.fingerprint && !item.profile)) return;
    const { value } = await confirmer.choose(item.profile
      ? `Otto remembers a separate profile for ${item.origin} on this Mac. If you sign out or your session expires, sign in again on that computer. A private window leaves this profile unchanged.`
      : `Remember sign-in for ${item.origin} in a separate profile on this Mac? This requires macOS 14 or later. Only enable this on a Mac you trust.`, {
      title: 'Sign-in options',
      options: item.profile ? [
        { label: 'Open privately', value: 'private', kind: 'primary' },
        { label: 'Forget profile…', value: 'forget', kind: 'danger' },
      ] : [
        { label: 'Open privately', value: 'private' },
        { label: 'Remember and open', value: 'remember', kind: 'primary' },
      ],
    });
    if (!value || key !== owner || !canPair || opening) return;
    if (value === 'forget') await forget(item, trigger);
    else if (value === 'private' || value === 'remember') await openWindow(owner, item.origin, item, item.fingerprint, value);
  }

  // The address field may contain an unrelated draft when a saved row is used.
  function savedAction(origin: string, run: () => Promise<void>): void {
    forgottenProfile = '';
    error = '';
    errorOrigin = origin;
    void run();
  }

  function revealProblem(node: HTMLElement): void {
    node.scrollIntoView({ block: 'nearest' });
  }

  async function openServe(owner: string, origin: string, previous?: SavedComputer) {
    if (!canPair || opening || previous?.fingerprint) return;
    if (previous?.profile) return openWindow(owner, origin, previous, null, 'saved');
    const { value } = await confirmer.choose(
      `Open ${origin} in Otto? macOS verifies the Tailscale HTTPS certificate. Remember sign-in only on a trusted Mac running macOS 14 or later.`,
      {
        title: 'Connect over Tailscale?',
        options: [
          { label: 'Open privately', value: 'private', kind: 'primary' },
          { label: 'Remember sign-in and open', value: 'remember' },
        ],
      },
    );
    if (value === 'private' || value === 'remember') await openWindow(owner, origin, previous, null, value);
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
    if (owner && pair && !entry?.fingerprint && isTailscaleServe(origin)) {
      await openServe(owner, origin, entry);
      return;
    }
    if (owner && (pair || entry?.fingerprint)) {
      await openPaired(owner, origin, entry);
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

  async function forget(item: SavedComputer, profileTrigger?: HTMLButtonElement): Promise<void> {
    const owner = key;
    const { origin, fingerprint, profile } = item;
    if (!owner || opening || (profile && !canPair)) return;
    const name = remoteDisplayName(origin, labels[origin]);
    const message = profileTrigger
      ? `Delete the saved sign-in and website data for ${name} on this Mac? The address stays in Saved computers.`
      : profile
        ? `Remove ${name}, its saved ${fingerprint ? 'fingerprint, ' : ''}sign-in and website data from this Mac?`
        : `Remove ${name}${fingerprint ? ' and its saved fingerprint' : ''} from this device’s list? Open windows and sessions stay active.`;
    if (!await confirmer.ask(message, {
      title: profileTrigger ? 'Forget profile?' : 'Forget computer?', confirmLabel: profileTrigger ? 'Forget profile' : 'Forget',
    }) || owner !== key || opening) return;
    error = '';
    removing = true;
    opening = origin;
    try {
      if (profile) {
        const { invoke } = await import('#desktop/core');
        if (!canPair || !currentEntries(owner, origin, item)) return;
        await invoke('forget_remote_profile', { origin, fingerprint, profile });
      }
      const entries = currentEntries(owner, origin, item);
      if (!entries) return;
      if (profileTrigger) {
        if (store(owner, entries.map(entry => entry.origin === origin ? { origin, fingerprint } : entry))) {
          // The phone toast overlaps the button that regains focus.
          forgottenProfile = origin;
        }
      } else if (store(owner, entries.filter(entry => entry.origin !== origin))) {
        saveLabels(owner, remoteLabels(lsGet(owner + '.labels'), saved.map(entry => entry.origin)));
        toasts.success('Computer forgotten', name);
      }
    } catch (e) {
      if (owner === key) error = `${origin} — ${loadErrorText(e)}`;
    } finally {
      opening = '';
      removing = false;
      await tick();
      if (key === owner) {
        if (document.activeElement === document.body) (profileTrigger?.isConnected ? profileTrigger : field)?.focus();
        if (profileTrigger && document.activeElement === profileTrigger) {
          profileTrigger.closest('.computer')?.querySelector('[role="status"]')?.scrollIntoView({ block: 'nearest' });
        }
      }
    }
  }
</script>

{#snippet addressForm()}
  <form onsubmit={(event) => { event.preventDefault(); errorOrigin = ''; void connect(address, canPair); }}>
    <label for="remote-address">Otto address</label>
    <div class="connect">
      <input id="remote-address" class="input" dir="ltr" inputmode="url" autocomplete="off"
        autocapitalize="off" spellcheck="false" placeholder="https://studio.example.com"
        onfocus={(event) => event.currentTarget.scrollIntoView({ block: 'nearest', inline: 'nearest' })}
        bind:this={field} bind:value={address} oninput={() => { if (!errorOrigin) error = ''; }}
        aria-invalid={!!addressError} aria-describedby={addressError ? 'remote-error' : 'remote-help'} />
      {#if canPair}
        <button class="btn primary" type="submit" disabled={!address.trim() || !!opening}>{paired ? 'Open paired Otto' : serve ? 'Open in Otto…' : 'Pair and open…'}</button>
        {#if !paired}
          <button class="btn" type="button" disabled={!address.trim() || !!opening} onclick={() => { errorOrigin = ''; void connect(address); }}>Browser…</button>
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
      {@const action = removing ? 'Removing' : 'Verifying'}
      <p use:announceShown={`${action} ${opening}…`}>{action} <bdi dir="ltr">{opening}</bdi>…</p>
    {:else if addressError}
      {#if canPair && target.origin}
        <div id="remote-error">
          <LoadState what="the remote computer" variant="compact" empty error={addressError} onretry={() => void connect(address, true)} />
        </div>
      {:else}
        <p class="problem" id="remote-error" use:announceShown={{ text: addressError, assertive: true }}>{addressError}</p>
      {/if}
    {:else if missingRowError}
      <p class="problem" id="remote-error" use:announceShown={{ text: missingRowError, assertive: true }} use:revealProblem>{missingRowError}</p>
    {/if}
    <p id="remote-help">
      {#if onclose && target.origin}
        Sign in separately at <bdi dir="ltr">{target.origin}</bdi>. This window stays open.
      {:else if canPair && serve}
        For Tailscale Serve, use the HTTPS address from Phone access. macOS verifies this connection. The Daemon fingerprint applies to the direct network listener.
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
        Pair another Mac to open its Otto and set up remote MCP. Windows open privately unless you choose to keep a profile for that computer.
      {:else}
        Open another computer’s Otto in a separate browser tab.
      {/if}
    </SectionIntro>
    <RemoteAudienceRouter
      initial="mac"
      currentSection="remote-computers"
      env={{ status: setup, isPairedPhone: phoneDevice.isPairedPhone }}
    />
    <SettingsGroup>
      {@render addressForm()}
      {#if key && !phoneDevice.isPairedPhone}
        {#key key}
          <details ontoggle={(event) => { if (event.currentTarget.open) void loadPeers(); }}>
            <summary>Find a Mac on Tailscale</summary>
            {#if setup}
              <TailscaleSetup status={setup} {loading} onrefresh={loadPeers} target={serve ? target.origin : null} />
            {/if}
            <LoadState what="Tailscale devices" variant="compact" {loading} error={loadError} empty={!peers.length && !direct.length} onretry={loadPeers}>
              {#snippet emptyView()}<p>{emptyText}</p>{/snippet}
              <p>Online in Tailscale. You’ll still need Otto running on that Mac and a separate sign-in.</p>
              <select class="input" dir="ltr" aria-label="Online Macs" value={peers.includes(address) || direct.some(d => d.origin === address) ? address : ''} onchange={(event) => {
                address = event.currentTarget.value;
                error = '';
                field.focus();
              }}>
                <option value="" disabled>Choose a Mac…</option>
                {#if direct.length}
                  <optgroup label="Direct IP · no DNS required">
                    {#each direct as d (d.origin)}<option value={d.origin}>{d.name} · {d.origin}</option>{/each}
                  </optgroup>
                {/if}
                {#if peers.length}
                  <optgroup label="Tailscale Serve · HTTPS name">
                    {#each peers as peer (peer)}<option value={peer}>{peer}</option>{/each}
                  </optgroup>
                {/if}
              </select>
              {#if direct.some(d => d.origin === address)}
                <p>Using a Tailscale IP. Change 7701 above if the other Mac uses a different listener port. Verify its Daemon fingerprint.</p>
              {/if}
            </LoadState>
          </details>
        {/key}
      {/if}
    </SettingsGroup>
    {#if saved.length}
      <SettingsGroup title="Saved computers" role="list" aria-label="Saved computers">
        {#if mismatchWarning}
          <div class="dup-warn" use:announceShown={{ text: mismatchWarning, assertive: true }}>
            <Icon name="warning" size={12} />
            <span>{mismatchWarning}</span>
            {#if mismatchCandidate}
              <button type="button" class="btn small" onclick={() => confirmReselectMachine(mismatchCandidate)}>
                Confirm {remoteDisplayName(mismatchCandidate.origin, mismatchCandidate.label)}
              </button>
            {/if}
          </div>
        {/if}
        {#if duplicateLabels.size > 0}
          <p class="dup-warn" role="note">
            <Icon name="warning" size={12} />
            <span>Multiple saved computers share the same name. Otto binds pending remote actions to each computer’s verified origin and SHA-256 fingerprint — never its display name — and requires reselection if a reconnect switches hosts.</span>
          </p>
        {/if}
        {#each saved as item (item.origin)}
          {@const { origin, fingerprint, profile } = item}
          {@const failed = !opening && error && origin === errorOrigin}
          {@const shortFp = shortFingerprint(fingerprint)}
          {@const dupLabel = duplicateLabels.has(origin)}
          {@const diag = diagnostics[origin.toLowerCase()] ?? diagStore?.get(origin)}
          {@const hostNotice = hostnameNoticeFor(origin)}
          <div class="computer" role="listitem" aria-describedby={failed ? 'remote-error' : undefined}>
            <button class="open" disabled={!!opening || (!!(fingerprint || profile) && !canPair)} onclick={() => savedAction(origin, () => connect(origin, !!profile))}>
              <Icon name="external" size={14} />
              <span>{#if labels[origin]}<strong>{labels[origin]}</strong>{/if}<bdi dir="ltr">{origin}</bdi>{#if dupLabel && shortFp}<span class="mono fp-tag" dir="ltr"> · SHA-256 {shortFp}</span>{/if}</span>
              {#if fingerprint}<span class="chip ok pairing-status" title="SHA-256 {fingerprint}">Paired</span>{/if}
            </button>
            {#if canPair && (fingerprint || profile)}
              <button class="btn" disabled={!!opening} aria-label="{profile ? 'Remembered profile' : 'Sign-in options'} for {origin}" onclick={event => {
                const trigger = event.currentTarget;
                savedAction(origin, () => signInOptions(item, trigger));
              }}>{profile ? 'Remembered profile…' : 'Sign-in…'}</button>
              {#if fingerprint}<RemoteMcpConfig {origin} {fingerprint} />{/if}
            {:else if canPair}
              <button class="btn" disabled={!!opening} onclick={() => savedAction(origin, () => connect(origin, true))}>{isTailscaleServe(origin) ? 'Open in Otto…' : 'Pair…'}</button>
            {/if}
            <button class="btn" disabled={!!opening} aria-label="Diagnostics for {origin}" aria-expanded={openDiagOrigin === origin} onclick={() => { openDiagOrigin = openDiagOrigin === origin ? '' : origin; }}>Diagnostics</button>
            <button class="btn" disabled={!!opening} aria-label="Rename {origin}" onclick={() => void rename(item)}>Name</button>
            <button class="icon-btn" disabled={!!opening || (!!profile && !canPair)} title="Forget {origin}" aria-label="Forget {origin}" onclick={() => savedAction(origin, () => forget(item))}>
              <Icon name="x" size={14} />
            </button>
            {#if openDiagOrigin === origin && diag}
              <div class="diag-box">
                <p><strong>Diagnostics for <bdi dir="ltr">{origin}</bdi></strong> · Status: {diag.status}{diag.reconnectCount > 0 ? ` · retries: ${diag.reconnectCount}` : ''}</p>
                {#if diag.lastError}<p class="problem">{diag.lastError}</p>{:else}<p>{diag.note}</p>{/if}
                {#if hostNotice}
                  <p>Hostname may have changed from <bdi dir="ltr">{hostNotice.previousHost}</bdi> to <bdi dir="ltr">{hostNotice.currentHost}</bdi>. Re-pair to verify the new host.</p>
                {/if}
                <button type="button" class="btn small" onclick={() => clearDiag(origin)}>Clear diagnostics</button>
              </div>
            {/if}
            {#if failed}
              <p class="problem" id="remote-error" use:announceShown={{ text: error, assertive: true }} use:revealProblem>{error}</p>
            {/if}
            <!-- Keep the live region mounted so the text change is announced. -->
            <p role="status">{#if !profile && forgottenProfile === origin}Profile forgotten. {remoteDisplayName(origin, labels[origin])} will open privately.{/if}</p>
          </div>
        {/each}
      </SettingsGroup>
    {/if}
  </PageBody>
</div>
{/if}

<style>
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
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
  .connect, .computer {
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
  .dup-warn {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-3);
    padding: var(--sp-4);
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
  }
  .dup-warn :global(svg) {
    flex: none;
    margin-block-start: var(--sp-1);
  }
  .fp-tag {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .diag-box {
    flex-basis: 100%;
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--sp-2);
    padding: var(--sp-3);
    border-radius: var(--radius-s);
    border: 1px solid var(--separator);
    background: var(--surface-2);
  }
  .computer p {
    flex-basis: 100%;
    min-inline-size: 0;
  }
  .computer p:empty { position: absolute; }
  bdi {
    overflow-wrap: anywhere;
  }
  .open {
    flex: 1 1 180px;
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
  .open .pairing-status { flex: none; white-space: nowrap; }
  .computer { container-type: inline-size; }
  @container (max-width: 580px) {
    .open { flex-basis: 100%; }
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
