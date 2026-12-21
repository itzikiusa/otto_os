<script lang="ts">
  import { formatDateTime, formatTime } from '../../lib/intlCache';
  import { announce } from '../../lib/announce.svelte';
  import { untrack } from 'svelte';
  import { api } from '../../lib/api/client';
  import { loadErrorText } from '../../lib/loadError';
  import { pollWhileVisible } from '../../lib/poll';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import type { SessionNetwork } from '../../lib/api/types';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  const NetworkProfilePickerLazy = lazyComponent(() => import('./NetworkProfilePicker.svelte'));
  let { sessionId, workspaceId, selectedProfileId = '', editable = false, manageEditable = false, defaultOpen = false, onchange }: {
    sessionId: string; workspaceId: string; selectedProfileId?: string; editable?: boolean; manageEditable?: boolean;
    /** Start expanded (opened on purpose from the session's ⋯ menu). */
    defaultOpen?: boolean;
    onchange?: (id: string) => Promise<void>;
  } = $props();
  let network = $state.raw<SessionNetwork | null>(null);
  let error = $state('');
  let lastGood = $state('');
  let source = '';
  let changeSeq = 0;
  let open = $state(untrack(() => defaultOpen));
  let busy = $state(false);
  let refresh = $state(0);
  // Status enum → words ("disabled" means no profile: a direct connection).
  const STATUS_LABEL: Record<SessionNetwork['status'], string> = {
    connected: 'Connected', error: 'Error', stopped: 'Stopped', disabled: 'Direct',
  };
  $effect(() => {
    const id = sessionId;
    const key = JSON.stringify([workspaceId, id, selectedProfileId]);
    void refresh;
    if (key !== source) {
      source = key;
      network = null;
      lastGood = '';
      error = '';
      busy = false;
      ++changeSeq;
    }
    // lib/poll.ts: no timer wake-ups while the window is hidden (one catch-up
    // tick on return), no overlapping requests, failure backoff, and the
    // in-flight read is aborted when the pane unmounts. After the first read,
    // only a profiled (or expanded) strip keeps polling.
    let first = true;
    const p = pollWhileVisible(async (signal) => {
      const due = first || untrack(() => open || selectedProfileId || network?.profile_id);
      first = false;
      if (!due) return;
      try {
        // Background lane: a status poll never takes an interactive socket.
        const next = await api.bg.get<SessionNetwork>(`/sessions/${id}/network`, signal);
        if (signal.aborted) return;
        network = next;
        lastGood = formatTime(Date.now());
        error = '';
      } catch (e) {
        if (signal.aborted) return;
        network = null;
        error = loadErrorText(e);
        return false;
      }
    }, { ms: 5000 });
    const stopSync = syncPollerWithPageActive(p, isPageActive);
    return () => { stopSync(); p.stop(); };
  });
  async function choose(id: string) {
    if (!onchange) return;
    const seq = ++changeSeq;
    busy = true;
    try { await onchange(id); if (changeSeq === seq) refresh++; }
    catch (e) { if (seq === changeSeq) error = loadErrorText(e); }
    finally { if (seq === changeSeq) busy = false; }
  }
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  // A derived string, so a poll that returns the same error doesn't re-announce it.
  const networkError = $derived(network?.error ?? '');
  $effect(() => { if (networkError) announce(`${networkError} Restart the session to rebuild its forwards.`, { assertive: true }); });
  $effect(() => { if (error) announce(error, { assertive: true }); });
  const healthDotClass = $derived(
    error || network?.status === 'error'
      ? 'is-err'
      : network?.restart_required
        ? 'is-warn'
        : network?.status === 'connected'
          ? 'is-ok'
          : 'is-idle',
  );
</script>
<details class="network" bind:open data-testid="network-status">
  <summary aria-expanded={open}>
    <span class="chev" class:open aria-hidden="true"><Icon name="chevronRight" size={12} /></span>
    <span class="health-dot {healthDotClass}" aria-hidden="true"></span>
    <span class="sum-text">Network: {network?.profile_name || (selectedProfileId ? 'selected profile' : 'none')} · {network ? (STATUS_LABEL[network.status] ?? network.status) : error ? 'Status unavailable' : 'Checking…'}{#if network?.restart_required}{' · '}<span class="warn">Restart required</span>{/if}</span>
  </summary>
  <div class="contents">
    {#if network?.status === 'connected'}<p>SSH forwards ready. Service health is not checked.</p>{/if}
    {#if network?.forwards_started_at}
      <p>Forwards opened {formatDateTime(network.forwards_started_at)}{#if network.forwards_ended_at} · ended {formatDateTime(network.forwards_ended_at)}{/if}</p>
    {/if}
    {#if network?.error}<p class="error">{network.error} Restart the session to rebuild its forwards.</p>{/if}
    {#if network?.restart_required}<p>Restart required to apply the selected profile or its latest settings.</p>{/if}
    {#each network?.status === 'connected' ? network.endpoints : [] as endpoint (endpoint.name)}
      {@const localAddr = `${endpoint.host}:${endpoint.port}`}
      {@const envExports = [
        `export OTTO_TUNNEL_${endpoint.name.toUpperCase()}_HOST=${endpoint.host}`,
        `export OTTO_TUNNEL_${endpoint.name.toUpperCase()}_PORT=${endpoint.port}`,
        ...(endpoint.host_env ? [`export ${endpoint.host_env}=${endpoint.host}`] : []),
        ...(endpoint.port_env ? [`export ${endpoint.port_env}=${endpoint.port}`] : []),
      ].join('\n')}
      <div class="endpoint">
        <div class="ep-head">
          <strong>{endpoint.name}</strong>
          <button type="button" class="icon-btn" onclick={() => void copyWithToast(localAddr, `${endpoint.name} address`)} aria-label="Copy {localAddr}" title="Copy {localAddr}"><Icon name="copy" size={12} /></button>
          <button type="button" class="btn small ghost" onclick={() => void copyWithToast(envExports, `${endpoint.name} env exports`)} title="Copy export statements">Copy env</button>
        </div>
        <div class="ep-line"><code>{localAddr} → {endpoint.remote_host}:{endpoint.remote_port}</code></div>
        <div class="ep-line"><code>OTTO_TUNNEL_{endpoint.name.toUpperCase()}_HOST={endpoint.host}</code></div>
        <div class="ep-line"><code>OTTO_TUNNEL_{endpoint.name.toUpperCase()}_PORT={endpoint.port}</code></div>
        {#if endpoint.host_env}<div class="ep-line"><code>{endpoint.host_env}={endpoint.host}</code></div>{/if}
        {#if endpoint.port_env}<div class="ep-line"><code>{endpoint.port_env}={endpoint.port}</code></div>{/if}
      </div>
    {/each}
    {#if error}
      <p class="error">{error}</p>
      {#if !network && lastGood}<p>Last successful check at {lastGood}</p>{/if}
    {/if}
    <button type="button" class="btn small" onclick={() => refresh++}>Refresh network status</button>
    {#if editable && onchange && open}
      <LazyMount
        lazy={NetworkProfilePickerLazy}
        what="network profile picker"
        quiet
        props={{
          workspaceId,
          value: selectedProfileId,
          onchange: (id: string) => void choose(id),
          onprofilesaved: (p: { id: string }) => { if (p.id === selectedProfileId) refresh++; },
          editable: manageEditable,
          disabled: busy,
        }}
      />
      <p>Profile changes apply on the next restart.</p>
    {/if}
  </div>
</details>
<style>
  .network { flex-shrink: 0; min-width: 0; border-block-end: 1px solid var(--border); font-size: var(--fs-xs); }
  summary { cursor: pointer; padding: 4px 8px; display: flex; align-items: center; gap: 4px; color: var(--text-dim); list-style: none; }
  summary::-webkit-details-marker { display: none; }
  summary:hover { color: var(--text); }
  .chev { display: inline-flex; flex-shrink: 0; transition: transform var(--dur-fast) ease-out; }
  .chev.open { transform: rotate(90deg); }
  /* Icon already mirrors chevronRight in RTL (points start-ward when closed);
     open must turn the mirrored glyph the other way to point down. */
  :global([dir='rtl']) .chev.open { transform: rotate(-90deg); }
  .sum-text { min-width: 0; overflow-wrap: anywhere; }
  .health-dot { inline-size: 7px; block-size: 7px; border-radius: 50%; flex-shrink: 0; background: var(--status-idle); }
  .health-dot.is-ok { background: var(--status-working); }
  .health-dot.is-warn { background: var(--status-warn); }
  .health-dot.is-err { background: var(--status-exited); }
  .ep-head { display: flex; align-items: center; gap: var(--sp-1); }
  .ep-line { display: flex; align-items: center; gap: var(--sp-1); }
  .warn { color: var(--warning); }
  @media (prefers-reduced-motion: reduce) { .chev { transition: none; } }
  .contents { max-height: 40vh; overflow: auto; padding: 4px 8px; } .endpoint { display: grid; gap: 2px; margin-block: 8px; }
  code { white-space: normal; overflow-wrap: anywhere; } p { margin: 6px 0; } .error { color: var(--danger); }
</style>
