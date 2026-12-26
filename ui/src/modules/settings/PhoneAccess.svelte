<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  const PHONE_TIME_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  // Settings → Phone access. Reach Otto from your own phone over Tailscale
  // (tailnet-only, WireGuard-encrypted — never Funnel), pair it with a QR +
  // a 6-digit comparison code approved here, and manage paired devices.
  // Routes: /api/v1/phone/* (docs/contracts/api.md "Phone access").
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import SectionIntro from './SectionIntro.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import PhoneTunnel from './PhoneTunnel.svelte';
  import PhoneHandoffModal from '../../lib/components/PhoneHandoffModal.svelte';
  import { sectionLabel } from './sections';
  import { phoneApi } from '../../lib/api/phone';
  import type { PhoneAccessStatus, PhoneDevice } from '../../lib/api/types';
  import { phoneDevice } from '../../lib/stores/phoneDevice.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { rel } from '../../lib/stores/now.svelte';
  import { setToken } from '../../lib/api/client';
  import { plural } from '../../lib/plural';
  import { copyWithToast } from '../../lib/clipboard';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { usePagePoll } from '../../lib/pagePoll.svelte';

  let status = $state<PhoneAccessStatus | null>(null);
  let loading = $state(true);
  let loadError = $state('');
  let devices = $state.raw<PhoneDevice[]>([]);
  let devicesError = $state('');
  let devicesLoading = $state(true);
  let switching = $state(false);
  let revokingAll = $state(false);
  let unpairing = $state(false);
  let pairOpen = $state(false);
  let busy = $state<Set<string>>(new Set());
  let loadSeq = 0;
  let devicesSeq = 0;
  let destroyed = false;

  $effect(() => () => {
    destroyed = true;
    loadSeq++;
    devicesSeq++;
  });

  /** The note reads like an HTTPS certificate failure (the DNS clash). */
  const httpsFailed = $derived(!!status?.note && /https|certificate|cert|let.?s encrypt|dns/i.test(status.note));

  async function load(includeDevices = true): Promise<void> {
    const seq = typeof loadSeq === 'number' ? ++loadSeq : 0;
    const stale = () => (typeof destroyed === 'boolean' && destroyed) || (typeof loadSeq === 'number' && seq !== loadSeq);
    loading = true;
    loadError = '';
    await phoneDevice.ensure();
    if (stale()) return;
    if (phoneDevice.isPairedPhone) {
      loading = false;
      if (typeof devicesLoading === 'boolean') devicesLoading = false;
      return;
    }
    const statusTask = (async () => {
      try {
        const next = await phoneApi.status();
        if (stale()) return;
        status = next;
      } catch (e) {
        if (stale()) return;
        loadError = loadErrorText(e);
      } finally {
        if (!stale()) loading = false;
      }
    })();
    await Promise.all([statusTask, includeDevices ? loadDevices() : undefined]);
  }

  async function loadDevices(): Promise<void> {
    const seq = typeof devicesSeq === 'number' ? ++devicesSeq : 0;
    const stale = () => (typeof destroyed === 'boolean' && destroyed) || (typeof devicesSeq === 'number' && seq !== devicesSeq);
    if (typeof devicesLoading === 'boolean') devicesLoading = true;
    devicesError = '';
    try {
      const next = await phoneApi.devices();
      if (stale()) return;
      devices = next;
    } catch (e) {
      if (stale()) return;
      devicesError = loadErrorText(e);
    } finally {
      if (!stale() && typeof devicesLoading === 'boolean') devicesLoading = false;
    }
  }

  $effect(() => {
    void load();
  });

  /** Read both again in the background: no loading state, a failed read keeps
   *  what is shown, and a change made here meanwhile wins. */
  async function refresh(): Promise<boolean> {
    if (loading || devicesLoading || switching || revokingAll || busy.size) return true;
    if (phoneDevice.isPairedPhone) return phoneDevice.refresh(); // all a phone may see here
    const [s, d] = [loadSeq, devicesSeq];
    const [nextStatus, nextDevices] = await Promise.allSettled([phoneApi.status(), phoneApi.devices()]);
    if (destroyed) return true;
    if (nextStatus.status === 'fulfilled' && s === loadSeq && !switching) { status = nextStatus.value; loadError = ''; }
    if (nextDevices.status === 'fulfilled' && d === devicesSeq) { devices = nextDevices.value; devicesError = ''; }
    return nextStatus.status === 'fulfilled' && nextDevices.status === 'fulfilled';
  }
  // A phone paired, renamed or revoked elsewhere is an event. Tailscale going
  // up or down is not: the daemon answers from its cached `tailscale status`.
  useResourceSync({ kinds: ['phone'], refetch: refresh });
  usePagePoll(refresh, 30_000);

  async function setServing(enabled: boolean): Promise<void> {
    if (switching || !status || (typeof destroyed === 'boolean' && destroyed)) return;
    const snap = status;
    if (enabled) {
      const ok = await confirmer.ask(
        `Serve Otto to your tailnet at ${snap.self_name ?? 'this Mac’s Tailscale name'}? Only devices signed in to your tailnet${snap.tailnet ? ` (${snap.tailnet})` : ''} can reach it, and each still needs a paired device or your password. Otto never uses Tailscale Funnel (public internet).`,
        { title: 'Turn on Phone access', confirmLabel: 'Turn on' },
      );
      if (!ok || switching || (typeof destroyed === 'boolean' && destroyed)) return;
    } else {
      const ok = await confirmer.ask(
        'Stop serving Otto to your tailnet? Paired phones stay paired but can’t reach Otto until you turn it back on. Other Tailscale serve entries on this Mac are left alone.',
        { title: 'Turn off Phone access', confirmLabel: 'Turn off', danger: true },
      );
      if (!ok || switching || (typeof destroyed === 'boolean' && destroyed)) return;
    }
    switching = true;
    try {
      const next = await phoneApi.serve(enabled);
      if (typeof loadSeq === 'number') loadSeq++;
      if (typeof loading === 'boolean') loading = false;
      if (typeof destroyed === 'boolean' && destroyed) return;
      status = next;
      toasts.success(enabled ? 'Phone access on' : 'Phone access off', enabled ? next.serving?.url : undefined);
    } catch (e) {
      if (typeof destroyed === 'boolean' && destroyed) return;
      toasts.error(enabled ? 'Couldn’t turn on Phone access' : 'Couldn’t turn off Phone access', loadErrorText(e));
    } finally {
      switching = false;
    }
  }

  function mark(id: string, on: boolean): void {
    const next = new Set(busy);
    if (on) next.add(id);
    else next.delete(id);
    busy = next;
  }

  async function rename(d: PhoneDevice): Promise<void> {
    if (busy.has(d.id) || (typeof revokingAll === 'boolean' && revokingAll) || (typeof destroyed === 'boolean' && destroyed)) return;
    const name = await confirmer.promptText('Name this phone', {
      title: 'Rename phone',
      confirmLabel: 'Rename',
      initial: d.name,
      placeholder: 'My iPhone',
    });
    if (busy.has(d.id) || (typeof revokingAll === 'boolean' && revokingAll) || (typeof destroyed === 'boolean' && destroyed)) return;
    const trimmed = name?.trim();
    if (!trimmed || trimmed === d.name) return;
    mark(d.id, true);
    try {
      const upd = await phoneApi.rename(d.id, Array.from(trimmed).slice(0, 80).join(''));
      if (typeof devicesSeq === 'number') devicesSeq++;
      if (typeof devicesLoading === 'boolean') devicesLoading = false;
      if (typeof destroyed === 'boolean' && destroyed) return;
      devices = devices.map((x) => (x.id === d.id ? upd : x));
    } catch (e) {
      if (typeof destroyed === 'boolean' && destroyed) return;
      toasts.error('Couldn’t rename the phone', loadErrorText(e));
    } finally {
      mark(d.id, false);
    }
  }

  async function revoke(d: PhoneDevice): Promise<void> {
    if (busy.has(d.id) || (typeof revokingAll === 'boolean' && revokingAll) || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = await confirmer.ask(
      `Revoke “${d.name}”? It is signed out at once — open terminals and threads on it disconnect — and it must be paired again to come back.`,
      { title: 'Revoke phone', confirmLabel: 'Revoke', danger: true },
    );
    if (!ok || busy.has(d.id) || (typeof revokingAll === 'boolean' && revokingAll) || (typeof destroyed === 'boolean' && destroyed)) return;
    mark(d.id, true);
    try {
      await phoneApi.revoke(d.id);
      if (typeof devicesSeq === 'number') devicesSeq++;
      if (typeof devicesLoading === 'boolean') devicesLoading = false;
      if (typeof destroyed === 'boolean' && destroyed) return;
      devices = devices.filter((x) => x.id !== d.id);
      toasts.success('Phone revoked', d.name);
    } catch (e) {
      if (typeof destroyed === 'boolean' && destroyed) return;
      toasts.error('Couldn’t revoke the phone', loadErrorText(e));
    } finally {
      mark(d.id, false);
    }
  }

  async function revokeAll(): Promise<void> {
    if ((typeof revokingAll === 'boolean' && revokingAll) || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = await confirmer.ask(
      `Revoke all ${plural(devices.length, 'paired phone')}? Each is signed out at once and must be paired again.`,
      { title: 'Revoke all phones', confirmLabel: 'Revoke all', danger: true },
    );
    if (!ok || (typeof revokingAll === 'boolean' && revokingAll) || (typeof destroyed === 'boolean' && destroyed)) return;
    if (typeof revokingAll === 'boolean') revokingAll = true;
    try {
      const r = await phoneApi.revokeAll();
      if (typeof devicesSeq === 'number') devicesSeq++;
      if (typeof devicesLoading === 'boolean') devicesLoading = false;
      if (typeof destroyed === 'boolean' && destroyed) return;
      devices = [];
      toasts.success('Phones revoked', plural(r.revoked, 'phone'));
    } catch (e) {
      if (typeof destroyed === 'boolean' && destroyed) return;
      toasts.error('Couldn’t revoke the phones', loadErrorText(e));
    } finally {
      if (typeof revokingAll === 'boolean') revokingAll = false;
    }
  }

  async function unpairSelf(): Promise<void> {
    if ((typeof unpairing === 'boolean' && unpairing) || (typeof destroyed === 'boolean' && destroyed)) return;
    const ok = await confirmer.ask('Unpair this phone? You are signed out here and must pair it again from your Mac to come back.', {
      title: 'Unpair this phone',
      confirmLabel: 'Unpair',
      danger: true,
    });
    if (!ok || (typeof unpairing === 'boolean' && unpairing) || (typeof destroyed === 'boolean' && destroyed)) return;
    if (typeof unpairing === 'boolean') unpairing = true;
    try {
      await phoneApi.unpairSelf();
    } catch (e) {
      if (typeof unpairing === 'boolean') unpairing = false;
      if (typeof destroyed === 'boolean' && destroyed) return;
      toasts.error('Couldn’t unpair this phone', loadErrorText(e));
      return;
    }
    setToken(null);
    location.reload();
  }

  const abs = (ts: string | null | undefined): string | undefined => {
    if (!ts) return undefined;
    const d = new Date(ts);
    return Number.isNaN(d.getTime()) ? ts : PHONE_TIME_FMT.format(d);
  };
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('phone-access')} subtitle="Use Otto from your own phone">
    {#snippet actions()}
      {#if (status?.serving || status?.tunnel_url) && !loading && !loadError && !phoneDevice.isPairedPhone}
        <button class="btn primary" onclick={() => (pairOpen = true)}><Icon name="phone" size={13} /> Pair phone</button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable" onrefresh={loading || devicesLoading || phoneDevice.isPairedPhone ? undefined : () => load()}>
    {#if phoneDevice.isPairedPhone && phoneDevice.device}
      <SettingsGroup>
        <EmptyState icon="phone" variant="panel" title="You’re on a paired phone"
          body={`Signed in as “${phoneDevice.device.name}”. Pairing, approving phones and turning Phone access on or off are done on the Mac.`}>
          <button class="btn danger" onclick={() => void unpairSelf()}>Unpair this phone</button>
        </EmptyState>
      </SettingsGroup>
    {:else}
      <SectionIntro>Use Otto from your phone over your own Tailscale network, or through a Cloudflare tunnel of your own if the phone has no Tailscale. Turn one on, then pair the phone with a QR code.</SectionIntro>

      <LoadState what="Tailscale and pairing status" variant="compact" {loading} error={loadError} empty={!status || !!loadError} onretry={() => void load(false)} rows={3}>
        {#if status && !status.installed}
          <SettingsGroup title="Tailscale">
            <EmptyState icon="phone" variant="panel" title="Tailscale isn’t installed">
              <ol class="steps">
                <li>Install Tailscale on this Mac: <code>brew install --cask tailscale</code> or the Mac App Store.</li>
                <li>Install Tailscale on your phone (App Store / Play Store).</li>
                <li>Sign in to the <strong>same</strong> tailnet on both.</li>
                <li>Come back here and turn Phone access on.</li>
              </ol>
              <button class="btn" onclick={() => void load()}><Icon name="refresh" size={12} /> Check again</button>
            </EmptyState>
          </SettingsGroup>
        {:else if status}
          <SettingsGroup title="Tailscale">
            <div class="kv-row"><span class="k">Status</span><span class="v">
              {#if status.logged_in}<Badge tone="ok" label="Signed in" />{:else}<Badge tone="bad" label="Not signed in" />{/if}
              {#if status.backend_state}<span class="dim">{' · '}{status.backend_state}</span>{/if}
            </span></div>
            {#if status.tailnet}<div class="kv-row"><span class="k">Tailnet</span><span class="v">{status.tailnet}</span></div>{/if}
            {#if status.self_name}<div class="kv-row"><span class="k">This Mac</span><span class="v mono" dir="ltr">{status.self_name}</span></div>{/if}
            {#if status.self_ips.length}<div class="kv-row"><span class="k">Tailnet IP</span><span class="v mono" dir="ltr">{status.self_ips.join(', ')}</span></div>{/if}
            {#if !status.magic_dns}<div class="kv-row"><span class="k">MagicDNS</span><span class="v warn">Off — turn it on in the Tailscale admin console</span></div>{/if}
            {#if status.error}<div class="pa-err">{status.error}</div>{/if}
          </SettingsGroup>

          <SettingsGroup title="Serving">
            <div class="serve-row">
              {#if status.serving}
                <Badge tone="ok" label="On" />
                <Badge tone={status.serving.https ? 'ok' : 'info'} label={status.serving.https ? 'HTTPS' : 'HTTP over Tailscale'} />
                <a class="mono url" dir="ltr" href={status.serving.url} target="_blank" rel="noopener noreferrer">{status.serving.url}</a>
                {#if status.serving.https}
                  {@const url = status.serving.url}
                  <button class="icon-btn" aria-label="Copy Otto address" title="Copy Otto address" onclick={() => void copyWithToast(url, 'Otto address')}>
                    <Icon name="copy" size={14} />
                  </button>
                {/if}
              {:else}
                <Badge label="Off" /><span class="dim">Otto isn’t reachable from your phone.</span>
              {/if}
              {#if status.can_manage}
                {#if status.serving}
                  <button class="btn danger serve-action" disabled={switching} onclick={() => void setServing(false)}>{switching ? 'Turning off…' : 'Turn off'}</button>
                {:else}
                  <button class="btn serve-action" disabled={switching || !status.logged_in} onclick={() => void setServing(true)}>{switching ? 'Turning on…' : 'Turn on'}</button>
                {/if}
              {/if}
            </div>
            {#if status.note}<p class="note"><Icon name="info" size={12} /> <span>{status.note}</span></p>{/if}
            {#if httpsFailed}
              <p class="note">
                No padlock: HTTPS needs a Let’s Encrypt certificate, which tailscaled fetches through DNS. If another VPN
                puts its DNS server inside Tailscale’s <code>100.64.0.0/10</code> range, that lookup fails. Traffic is still
                end-to-end encrypted by WireGuard; only passkeys (which need HTTPS) are unavailable.
              </p>
            {/if}
            {#if status.other_serves}<p class="note"><Icon name="warning" size={12} /> <span>Other Tailscale serve entries exist on this Mac — Otto leaves them alone.</span></p>{/if}
            {#if !status.can_manage && !status.serving}
              <p class="note">Only the Otto owner (root) can turn Phone access on.</p>
            {/if}
            {#snippet footer()}
              <p class="note"><span>Otto listens on <code>127.0.0.1</code>, and Tailscale shares it only with devices in your tailnet.</span></p>
            {/snippet}
          </SettingsGroup>

          {#if status.devices.length}
            <SettingsGroup title="Devices in your tailnet">
              {#each status.devices as d (d.dns_name ?? d.name)}
                <div class="dev">
                  <span class="dot" class:on={d.online} aria-hidden="true"></span>
                  <span class="dev-name">{d.name}</span>
                  <span class="dim">{d.os ?? ''}{d.ips[0] ? ` · ${d.ips[0]}` : ''}</span>
                  <span class="sr-only">{d.online ? 'online' : 'offline'}</span>
                </div>
              {/each}
            </SettingsGroup>
          {/if}
        {/if}
      </LoadState>

      <PhoneTunnel onchange={() => void refresh()} />

      <SettingsGroup title="Paired phones">
        {#snippet actions()}
          {#if devices.length > 1}
            <button class="btn small danger" onclick={() => void revokeAll()}>Revoke all…</button>
          {/if}
        {/snippet}
        <LoadState what="the paired phone list" variant="compact" loading={devicesLoading} error={devicesError} empty={devices.length === 0}
          onretry={() => void loadDevices()} rows={2}>
          {#snippet emptyView()}
            <EmptyState icon="phone" variant="panel" title="No paired phones"
              body={status?.serving || status?.tunnel_url ? 'Use Pair phone to sign a phone in with a QR code.' : 'Turn on Phone access, then pair a phone.'} />
          {/snippet}
          <div role="list" aria-label="Paired phones">
            {#each devices as d (d.id)}
              <div class="pd" role="listitem">
                <div class="pd-main">
                  <span class="dev-name">{d.name}{#if d.current}<Badge tone="accent" label="This device" />{/if}</span>
                  <span class="dim" title={abs(d.last_seen_at)}>Last seen {rel(d.last_seen_at)}{d.last_ip ? ` · ${d.last_ip}` : ''}</span>
                  <span class="dim">Paired <span title={abs(d.created_at)}>{rel(d.created_at)}</span> · signs out if idle <span title={abs(d.idle_expires_at)}>{rel(d.idle_expires_at)}</span> · expires <span title={abs(d.expires_at)}>{rel(d.expires_at)}</span></span>
                </div>
                <div class="pd-actions">
                  <button class="btn small" disabled={busy.has(d.id)} onclick={() => void rename(d)} aria-label="Rename {d.name}" title="Rename"><Icon name="edit" size={12} /></button>
                  <button class="btn small danger" disabled={busy.has(d.id)} onclick={() => void revoke(d)}>Revoke…</button>
                </div>
              </div>
            {/each}
          </div>
        </LoadState>
        {#snippet footer()}
          <p class="note">Approve pairing on this Mac to let your phone sign in without a password.</p>
        {/snippet}
      </SettingsGroup>
    {/if}
  </PageBody>
</div>

{#if pairOpen}
  <PhoneHandoffModal onclose={() => (pairOpen = false)} onpaired={() => void loadDevices()} />
{/if}

<style>
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .kv-row {
    display: flex;
    gap: 12px;
    font-size: var(--fs-m);
    flex-wrap: wrap;
  }
  .k {
    min-inline-size: 96px;
    color: var(--text-dim);
  }
  .v {
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .warn {
    color: var(--warning);
  }
  .pa-err {
    color: var(--danger);
    font-size: var(--fs-s);
  }
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .serve-row {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .url {
    min-inline-size: 0;
    overflow-wrap: anywhere;
    font-size: var(--fs-s);
  }
  .note {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .note :global(svg) {
    vertical-align: middle;
  }
  .serve-action {
    margin-inline-start: auto;
  }
  .steps {
    text-align: start;
    margin: 0 0 10px;
    padding-inline-start: 20px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .dev {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-m);
    flex-wrap: wrap;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--text-dim);
  }
  .dot.on {
    background: var(--success);
  }
  .dev-name {
    display: inline-flex;
    gap: 6px;
    align-items: center;
    font-weight: 500;
  }
  .pd {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  /* Match the SettingsGroup row spacing inside the list. */
  .pd + .pd {
    margin-block-start: var(--sp-5);
    border-block-start: 1px solid var(--separator);
    padding-block-start: var(--sp-5);
  }
  .pd-main {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1 1 160px;
    min-inline-size: 0;
    overflow-wrap: anywhere;
  }
  .pd-actions {
    display: flex;
    gap: 6px;
    margin-inline-start: auto;
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
  code {
    font-family: var(--font-mono);
  }
</style>
