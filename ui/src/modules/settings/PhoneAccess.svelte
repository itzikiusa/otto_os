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
  import RemoteAudienceRouter from './RemoteAudienceRouter.svelte';
  import PhoneHandoffModal from '../../lib/components/PhoneHandoffModal.svelte';
  import { sectionLabel } from './sections';
  import { phoneApi } from '../../lib/api/phone';
  import type { PhoneAccessStatus, PhoneDevice } from '../../lib/api/types';
  import type { PhoneMachineIdentity, PhoneNotificationPolicyResp } from '../../lib/api/types/phone-operations';
  import { phoneDevice } from '../../lib/stores/phoneDevice.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { rel } from '../../lib/stores/now.svelte';
  import { api, setToken } from '../../lib/api/client';
  import { plural } from '../../lib/plural';
  import { copyWithToast } from '../../lib/clipboard';
  import { lsGet, lsSet } from '../../lib/storage';
  import { notificationPreviews } from '../../lib/stores/notificationPreviews.svelte';
  import { radioKey } from '../../lib/radioKey';
  import { detectTailscaleHostnameChange, formatMachineActionBadge } from '../../lib/remoteComputer';
  import {
    COMPACT_DIFF_MAX_BYTES,
    COMPACT_LOG_MAX_BYTES,
    LOW_DATA_SCROLLBACK_LINES,
    TRIAGE_BUDGET_BYTES,
    buildRevokeImpactMessage,
    formatLastVerifiedConnection,
    formatMobileNotificationPreview,
    loadLowDataScrollbackPref,
    loadLowPowerAutoPref,
    loadTriagePref,
    resolveTriageMode,
    saveLowDataScrollbackPref,
    saveLowPowerAutoPref,
    saveTriagePref,
    validateApprovalDeviceName,
    type RevokePreviewData,
    type TriagePreference,
    type VerifiedConnectionSummary,
  } from '../../lib/phonePair';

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
  let verifiedByDevice = $state.raw<Record<string, VerifiedConnectionSummary>>({});
  let triagePref = $state<TriagePreference>(loadTriagePref());
  let lowDataScrollback = $state(loadLowDataScrollbackPref());
  let lowPowerAuto = $state(loadLowPowerAutoPref());
  let hidePromptPreview = $state(notificationPreviews.hidden);
  let approvalName = $state(lsGet('otto_phone_approval_name') ?? '');
  let verifiedIdentity = $state.raw<PhoneMachineIdentity | null>(null);
  let lastServedOrigin = $state<string | null>(lsGet('otto_phone_last_served_origin'));
  let pendingHostnameOrigin = $state<string | null>(null);
  const approvalNameCheck = $derived(validateApprovalDeviceName(approvalName));
  const currentMachineName = $derived(
    status?.self_name?.split('.')[0]
      ?? status?.self_name
      ?? verifiedIdentity?.label?.trim()
      ?? (verifiedIdentity
        ? formatMachineActionBadge({
            machineId: verifiedIdentity.machine_id,
            origin: verifiedIdentity.origin,
            fingerprint: verifiedIdentity.fingerprint ?? null,
            label: verifiedIdentity.label,
          }).machineName
        : null)
      ?? 'This Mac',
  );
  const hostnameGuide = $derived(
    status?.serving?.url && lastServedOrigin
      ? detectTailscaleHostnameChange(lastServedOrigin, status.serving.url)
      : null,
  );
  const notifSample = $derived(
    formatMobileNotificationPreview(
      currentMachineName,
      'Approval needed',
      'Apply database migration 0210_indexes.sql to staging?',
      hidePromptPreview,
    ),
  );
  const effectiveTriageMode = $derived(resolveTriageMode(triagePref));
  const TRIAGE_OPTIONS: { value: TriagePreference; label: string }[] = [
    { value: 'auto', label: 'Auto on slow links' },
    { value: 'compact', label: 'Always compact (250 KB)' },
    { value: 'full', label: 'Full details' },
  ];
  function setTriagePref(next: TriagePreference): void {
    triagePref = next;
    saveTriagePref(next);
  }
  function toggleLowDataScrollback(on: boolean): void {
    lowDataScrollback = on;
    saveLowDataScrollbackPref(on);
  }
  function toggleLowPowerAuto(on: boolean): void {
    lowPowerAuto = on;
    saveLowPowerAutoPref(on);
  }
  async function toggleHidePromptPreview(on: boolean): Promise<void> {
    hidePromptPreview = on;
    notificationPreviews.set(on);
    try {
      await api.put('/phone/notification-policy', { hide_prompt_text: on, show_machine_name: true });
    } catch { /* local preference still applies */ }
  }
  function saveApprovalName(value: string): void {
    approvalName = value;
    const checked = validateApprovalDeviceName(value);
    if (checked.valid) lsSet('otto_phone_approval_name', checked.cleaned);
  }
  function acknowledgeHostnameChange(): void {
    // OT-36.06: Do NOT persist the new baseline origin until replacement pairing succeeds.
    pendingHostnameOrigin = status?.serving?.url ?? null;
    pairOpen = true;
  }
  function handlePaired(): void {
    const nextOrigin = pendingHostnameOrigin ?? (hostnameGuide?.changed ? status?.serving?.url ?? null : null);
    if (nextOrigin && typeof lsSet === 'function') {
      lsSet('otto_phone_last_served_origin', nextOrigin);
      lastServedOrigin = nextOrigin;
    }
    pendingHostnameOrigin = null;
    void loadDevices();
  }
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
    const loadNotifPolicy = async (): Promise<void> => {
      if (typeof api === 'undefined' || typeof api.get !== 'function') return;
      try {
        const res = await api.get<PhoneNotificationPolicyResp>('/phone/notification-policy');
        if (stale() || !res?.policy) return;
        hidePromptPreview = Boolean(res.policy.hide_prompt_text);
        notificationPreviews?.set?.(hidePromptPreview);
      } catch { /* local preference remains active */ }
    };
    if (phoneDevice.isPairedPhone) {
      // OT-36.04 & OT-36.21: Fetch verified machine identity and notification
      // policy (both allow require_owner_or_phone) before finishing load.
      const loadIdentity = async (): Promise<void> => {
        if (typeof api === 'undefined' || typeof api.get !== 'function') return;
        try {
          const id = await api.get<PhoneMachineIdentity>('/phone/identity');
          if (!stale() && id) verifiedIdentity = id;
        } catch { /* fallback name applies */ }
      };
      await Promise.all([loadIdentity(), loadNotifPolicy()]);
      if (stale()) return;
      loading = false;
      if (typeof devicesLoading === 'boolean') devicesLoading = false;
      return;
    }
    const statusTask = (async () => {
      try {
        const next = await phoneApi.status();
        if (stale()) return;
        status = next;
        if (next.serving?.url && typeof lsGet === 'function' && !lsGet('otto_phone_last_served_origin')) {
          lsSet('otto_phone_last_served_origin', next.serving.url);
          lastServedOrigin = next.serving.url;
        }
      } catch (e) {
        if (stale()) return;
        loadError = loadErrorText(e);
      } finally {
        if (!stale()) loading = false;
      }
    })();
    await Promise.all([statusTask, loadNotifPolicy(), includeDevices ? loadDevices() : undefined]);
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
      if (typeof api !== 'undefined' && typeof api.bg?.get === 'function') {
        void api.bg.get<Record<string, { verified_at_epoch?: number; peer_ip?: string | null; transport?: string | null; machine_name?: string | null }>>('/phone/devices/verified')
          .then((map) => {
            if (stale() || !map) return;
            verifiedByDevice = Object.fromEntries(Object.entries(map).map(([id, rec]) => [id, {
              verifiedAtEpoch: rec.verified_at_epoch,
              peerIp: rec.peer_ip,
              transport: rec.transport,
              machineName: rec.machine_name,
            }]));
          })
          .catch(() => {});
      }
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
    // OT-36.09: When impact preview fails, pass null to buildRevokeImpactMessage
    // (never claim zero attached sessions) and offer a Retry action before confirming.
    // NEVER fall through to phoneApi.revoke on retry exhaustion — require an
    // explicit affirmative choice (`confirmed === true`).
    let confirmed = false;
    for (let attempt = 0; attempt < 5; attempt++) {
      let preview: RevokePreviewData | null = null;
      let previewFailed = false;
      if (typeof api !== 'undefined' && typeof api.bg?.get === 'function') {
        try {
          preview = await api.bg.get<RevokePreviewData>(`/phone/devices/${encodeURIComponent(d.id)}/revoke-preview`);
        } catch {
          preview = null;
          previewFailed = true;
        }
      }
      if (busy.has(d.id) || (typeof revokingAll === 'boolean' && revokingAll) || (typeof destroyed === 'boolean' && destroyed)) return;
      const body = typeof buildRevokeImpactMessage === 'function'
        ? buildRevokeImpactMessage(d.name, preview)
        : `Revoke “${d.name}”? It is signed out at once — open terminals and threads on it disconnect — and it must be paired again to come back.`;
      if (previewFailed && typeof confirmer.choose === 'function') {
        const { value } = await confirmer.choose(body, {
          title: 'Revoke phone',
          options: [
            { label: 'Retry impact check', value: 'retry', kind: 'primary' },
            { label: 'Revoke anyway', value: 'revoke', kind: 'danger' },
          ],
        });
        if (busy.has(d.id) || (typeof revokingAll === 'boolean' && revokingAll) || (typeof destroyed === 'boolean' && destroyed)) return;
        if (value === 'retry') continue;
        if (value !== 'revoke') return;
        confirmed = true;
        break;
      }
      const ok = await confirmer.ask(body, { title: 'Revoke phone', confirmLabel: 'Revoke', danger: true });
      if (!ok || busy.has(d.id) || (typeof revokingAll === 'boolean' && revokingAll) || (typeof destroyed === 'boolean' && destroyed)) return;
      confirmed = true;
      break;
    }
    if (!confirmed) {
      toasts.error('Couldn’t verify revoke impact', 'Revoke was canceled after repeated impact check failures. Try again when reachable.');
      return;
    }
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
  <PageHeader title={sectionLabel('phone-access')} subtitle="Use Otto from your own phone over Tailscale">
    {#snippet actions()}
      {#if status?.serving && !loading && !loadError && !phoneDevice.isPairedPhone}
        <button class="btn primary" onclick={() => (pairOpen = true)}><Icon name="phone" size={13} /> Pair phone</button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable" onrefresh={loading || devicesLoading || phoneDevice.isPairedPhone ? undefined : () => load()}>
    {#if phoneDevice.isPairedPhone && phoneDevice.device}
      <SettingsGroup>
        <EmptyState icon="phone" variant="panel" title="You’re on a paired phone"
          body={`Signed in as “${phoneDevice.device.name}” on ${currentMachineName}. Pairing, approving phones and turning Phone access on or off are done on the Mac.`}>
          <button class="btn danger" onclick={() => void unpairSelf()}>Unpair this phone from {currentMachineName}</button>
        </EmptyState>
      </SettingsGroup>
      <SettingsGroup title="Mobile notification privacy">
        <div class="pa-prefs">
          <label class="pa-check"><input type="checkbox" checked={hidePromptPreview} onchange={(e) => void toggleHidePromptPreview(e.currentTarget.checked)} /><span>Hide prompt text from mobile notification previews</span></label>
          <p class="pa-preview"><strong>{notifSample.title}</strong> — {notifSample.body}</p>
        </div>
      </SettingsGroup>
    {:else}
      <SectionIntro>1. Connect the Mac and phone to the same Tailscale network. 2. Turn on Phone access. 3. Choose Pair phone and scan the QR code.</SectionIntro>

      <RemoteAudienceRouter
        initial="phone"
        currentSection="phone-access"
        env={{ status, isPairedPhone: phoneDevice.isPairedPhone }}
      />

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
              {#if status.backend_state}<span class="dim"> · {status.backend_state}</span>{/if}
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
            {#if hostnameGuide?.changed}
              <div class="pa-guide">
                <p class="note"><Icon name="warning" size={12} /> <span>Tailscale hostname changed from <code dir="ltr">{hostnameGuide.previousHost}</code> to <code dir="ltr">{hostnameGuide.currentHost}</code>. Re-pair phones so pending actions verify the new address.</span></p>
                <ol class="steps">
                  {#each hostnameGuide.steps as step (step)}<li>{step}</li>{/each}
                </ol>
                <button type="button" class="btn small" onclick={acknowledgeHostnameChange}>Verify &amp; re-pair phone</button>
              </div>
            {/if}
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
                  <span class="dim">{d.os ?? ''}{d.ips[0] ? ` · ${d.ips[0]}` : ''}{!d.online ? ' · asleep or unreachable on tailnet' : ''}</span>
                  <span class="sr-only">{d.online ? 'online' : 'offline'}</span>
                </div>
              {/each}
            </SettingsGroup>
          {/if}
        {/if}
      </LoadState>

      <SettingsGroup title="Paired phones">
        {#snippet actions()}
          <Badge tone="info" label={currentMachineName} />
          {#if devices.length > 1}
            <button class="btn small danger" onclick={() => void revokeAll()}>Revoke all…</button>
          {/if}
        {/snippet}
        <LoadState what="the paired phone list" variant="compact" loading={devicesLoading} error={devicesError} empty={devices.length === 0}
          onretry={() => void loadDevices()} rows={2}>
          {#snippet emptyView()}
            <EmptyState icon="phone" variant="panel" title="No paired phones"
              body={status?.serving ? 'Use Pair phone to sign a phone in with a QR code.' : 'Turn on Phone access, then pair a phone.'} />
          {/snippet}
          <div role="list" aria-label="Paired phones">
            {#each devices as d (d.id)}
              {@const verified = formatLastVerifiedConnection(d.last_seen_at, d.last_ip, verifiedByDevice[d.id])}
              <div class="pd" role="listitem">
                <div class="pd-main">
                  <span class="dev-name">{d.name}{#if d.current}<Badge tone="accent" label="This device" />{/if}</span>
                  <span class="dim" title={abs(verified.timestamp)}>{verified.timestamp ? `Last verified ${rel(verified.timestamp)}` : 'Not yet verified'}{verified.summary ? ` · ${verified.summary}` : ''}</span>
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

      <SettingsGroup title="Weak-network triage">
        <div class="triage-group" role="radiogroup" aria-label="Weak-network triage transfer mode">
          {#each TRIAGE_OPTIONS as opt (opt.value)}
            {@const checked = triagePref === opt.value}
            <button
              type="button"
              role="radio"
              class="triage-opt"
              class:active={checked}
              aria-checked={checked}
              tabindex={checked ? 0 : -1}
              onkeydown={radioKey}
              onclick={() => setTriagePref(opt.value)}
            >
              {opt.label}
            </button>
          {/each}
        </div>
        <div class="kv-row">
          <span class="k">Active budget</span>
          <span class="v">
            {#if effectiveTriageMode === 'compact'}
              <Badge tone="info" label="Compact · {Math.round(TRIAGE_BUDGET_BYTES / 1000)} KB cap" />
              <span class="dim"> Pending decisions and required evidence load first ({Math.round(COMPACT_DIFF_MAX_BYTES / 1024)} KB diff / {Math.round(COMPACT_LOG_MAX_BYTES / 1024)} KB log excerpts); older history waits for Load full details.</span>
            {:else}
              <Badge tone="ok" label="Full details" />
              <span class="dim"> Loads complete diffs, logs, and older history without compact trimming.</span>
            {/if}
          </span>
        </div>
        {#if effectiveTriageMode === 'compact'}
          <div class="triage-actions">
            <button type="button" class="btn small" onclick={() => setTriagePref('full')}>Load full details</button>
          </div>
        {/if}
        <div class="pa-prefs">
          <label class="pa-check"><input type="checkbox" checked={lowDataScrollback} onchange={(e) => toggleLowDataScrollback(e.currentTarget.checked)} /><span>Low-data terminal scrollback ({LOW_DATA_SCROLLBACK_LINES} lines) on slow connections</span></label>
          <label class="pa-check"><input type="checkbox" checked={lowPowerAuto} onchange={(e) => toggleLowPowerAuto(e.currentTarget.checked)} /><span>Reduce animations and polling automatically in low-power mode</span></label>
          <label class="pa-check"><input type="checkbox" checked={hidePromptPreview} onchange={(e) => void toggleHidePromptPreview(e.currentTarget.checked)} /><span>Hide prompt text from mobile notification previews</span></label>
          <p class="pa-preview"><strong>{notifSample.title}</strong> — {notifSample.body}</p>
          <div class="pa-name-row">
            <label for="pa-approval-name" class="k">Default phone name</label>
            <input id="pa-approval-name" class="input" dir="auto" placeholder="e.g. Work iPhone" value={approvalName} oninput={(e) => saveApprovalName(e.currentTarget.value)} aria-invalid={!approvalNameCheck.valid} />
            {#if !approvalNameCheck.valid}<span class="pa-err">{approvalNameCheck.error}</span>{/if}
          </div>
        </div>
      </SettingsGroup>
    {/if}
  </PageBody>
</div>

{#if pairOpen}
  <PhoneHandoffModal onclose={() => { pairOpen = false; pendingHostnameOrigin = null; }} onpaired={handlePaired} />
{/if}

<style>
  .settings-section { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .kv-row { display: flex; gap: 12px; font-size: var(--fs-m); flex-wrap: wrap; }
  .k { min-inline-size: 96px; color: var(--text-dim); }
  .v { min-inline-size: 0; overflow-wrap: anywhere; }
  .warn { color: var(--warning); }
  .pa-err { color: var(--danger); font-size: var(--fs-s); }
  .dim { color: var(--text-dim); font-size: var(--fs-s); }
  .serve-row { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; }
  .url { min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-s); }
  .note { margin: 0; font-size: var(--fs-s); color: var(--text-dim); }
  .note :global(svg) { vertical-align: middle; }
  .serve-action { margin-inline-start: auto; }
  .steps { text-align: start; margin: 0 0 10px; padding-inline-start: 20px; font-size: var(--fs-s); color: var(--text-dim); }
  .dev { display: flex; align-items: center; gap: 8px; font-size: var(--fs-m); flex-wrap: wrap; }
  .dot { inline-size: 8px; block-size: 8px; border-radius: 50%; background: var(--text-dim); }
  .dot.on { background: var(--success); }
  .dev-name { display: inline-flex; gap: 6px; align-items: center; font-weight: 500; }
  .pd { display: flex; align-items: center; gap: 10px; flex-wrap: wrap; }
  /* Match the SettingsGroup row spacing inside the list. */
  .pd + .pd { margin-block-start: var(--sp-5); border-block-start: 1px solid var(--separator); padding-block-start: var(--sp-5); }
  .pd-main { display: flex; flex-direction: column; gap: 2px; flex: 1 1 160px; min-inline-size: 0; overflow-wrap: anywhere; }
  .pd-actions { display: flex; gap: 6px; margin-inline-start: auto; }
  .sr-only { position: absolute; inline-size: 1px; block-size: 1px; overflow: hidden; clip: rect(0 0 0 0); white-space: nowrap; }
  .triage-group { display: flex; flex-wrap: wrap; gap: var(--sp-3); }
  .triage-opt {
    padding-block: var(--sp-3); padding-inline: var(--sp-5); min-block-size: var(--hit-min);
    border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface);
    color: var(--text); font: inherit; font-size: var(--fs-s); font-weight: 500; cursor: pointer;
  }
  .triage-opt:hover { background: var(--hover); }
  .triage-opt.active { background: var(--accent-soft); border-color: var(--accent-line); color: var(--accent-text); }
  .triage-actions { display: flex; gap: var(--sp-3); }
  .pa-guide { display: flex; flex-direction: column; gap: var(--sp-2); padding: var(--sp-4); border-radius: var(--radius-s); background: var(--warning-soft); }
  .pa-prefs { display: flex; flex-direction: column; gap: var(--sp-3); padding-block-start: var(--sp-3); border-block-start: 1px solid var(--separator); }
  .pa-check { display: flex; align-items: center; gap: var(--sp-3); font-size: var(--fs-s); color: var(--text); cursor: pointer; }
  .pa-preview { margin: 0; padding: var(--sp-3); border-radius: var(--radius-s); background: var(--surface-2); font-size: var(--fs-xs); color: var(--text-dim); }
  .pa-name-row { display: flex; align-items: center; gap: var(--sp-3); flex-wrap: wrap; }
  .pa-name-row input { flex: 1 1 180px; min-inline-size: 0; }
  code { font-family: var(--font-mono); }
</style>
