<script lang="ts">
  // Phone access without Tailscale: the person's own Cloudflare tunnel, run by
  // Otto with their token (Keychain). Off by default, never a public quick
  // tunnel; what gets reachable is said before it is turned on.
  import Badge from '../../lib/components/Badge.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import { phoneApi } from '../../lib/api/phone';
  import type { PhoneTunnel } from '../../lib/api/types';
  import { announce } from '../../lib/announce.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { usePagePoll } from '../../lib/pagePoll.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import type { BadgeTone } from '../../lib/status';

  /** The page shows Pair phone while the tunnel is on. */
  let { onchange }: { onchange?: () => void } = $props();

  let tunnel = $state.raw<PhoneTunnel | null>(null);
  let loading = $state(true);
  let error = $state('');
  let busy = $state('');
  let editing = $state(false);
  let hostname = $state('');
  let token = $state('');
  let formError = $state('');
  let seq = 0;

  const ready = $derived(!!tunnel?.hostname && tunnel.has_token);
  const badge = $derived.by((): { tone: BadgeTone; label: string; live?: boolean } => {
    if (!tunnel?.enabled) return { tone: 'neutral', label: 'Off' };
    if (tunnel.state === 'connected') return { tone: 'ok', label: 'Connected' };
    if (tunnel.state === 'failed') return { tone: 'bad', label: 'Not connected' };
    return { tone: 'info', label: 'Connecting', live: true };
  });

  async function load(quiet = false): Promise<boolean> {
    const mine = ++seq;
    if (!quiet) loading = true;
    try {
      const next = await phoneApi.tunnel();
      if (mine === seq) { tunnel = next; error = ''; }
      return true;
    } catch (e) {
      if (mine === seq) error = loadErrorText(e);
      return false;
    } finally {
      if (mine === seq) loading = false;
    }
  }
  $effect(() => { void load(); });
  const refresh = () => (busy ? Promise.resolve(true) : load(true));
  useResourceSync({ kinds: ['phone'], refetch: refresh });
  usePagePoll(refresh, 30_000);

  async function act(what: string, failed: string, run: () => Promise<PhoneTunnel | void>): Promise<boolean> {
    if (busy) return false;
    busy = what;
    seq++;
    try {
      const next = await run();
      if (next) tunnel = next;
      return true;
    } catch (e) {
      toasts.error(failed, loadErrorText(e));
      return false;
    } finally {
      busy = '';
      await load(true);
      onchange?.();
    }
  }

  function edit(): void {
    hostname = tunnel?.hostname ?? '';
    token = '';
    formError = '';
    editing = true;
  }

  async function saveSetup(): Promise<void> {
    if (busy || !hostname.trim() || (!token.trim() && !tunnel?.has_token)) return;
    busy = 'save';
    formError = '';
    seq++;
    try {
      tunnel = await phoneApi.setTunnel(hostname.trim(), token.trim() || undefined);
      token = '';
      editing = false;
      toasts.success('Tunnel saved', tunnel.enabled ? tunnel.hostname ?? undefined : 'It is off until you turn it on.');
      onchange?.();
    } catch (e) {
      formError = loadErrorText(e);
      announce(formError, { assertive: true });
    } finally {
      busy = '';
    }
  }

  async function turn(on: boolean): Promise<void> {
    if (!tunnel) return;
    const ok = on
      ? await confirmer.ask(
          `Anyone on the internet can then open the pairing page at https://${tunnel.hostname} and see Otto’s version. Everything else answers only to a phone you approved on this Mac; a password is not accepted there. Cloudflare decrypts the traffic on its way, so it could read what your phone shows, including terminals. If your tunnel has other hostnames, Otto’s cloudflared serves those too.`,
          { title: 'Make Otto reachable from the internet?', confirmLabel: 'Turn on', danger: true })
      : await confirmer.ask('Phones that use the tunnel lose the connection at once. They stay paired.', { title: 'Turn off the tunnel?', confirmLabel: 'Turn off' });
    if (ok) await act('turn', on ? 'Couldn’t turn on the tunnel' : 'Couldn’t turn off the tunnel', () => phoneApi.enableTunnel(on));
  }

  async function remove(): Promise<void> {
    const ok = await confirmer.ask('Otto stops the tunnel and deletes its token from your Keychain. The tunnel in your Cloudflare account stays.', { title: 'Remove the tunnel?', confirmLabel: 'Remove', danger: true });
    if (ok && (await act('remove', 'Couldn’t remove the tunnel', () => phoneApi.removeTunnel()))) toasts.success('Tunnel removed');
  }
</script>

<SettingsGroup title="Cloudflare tunnel" testid="phone-tunnel">
  <LoadState what="the tunnel" variant="compact" {loading} {error} empty={!tunnel} onretry={() => void load()} rows={2}>
    {#if tunnel}
      {#if !tunnel.installed && !ready}
        <EmptyState icon="globe" variant="panel" title="For a phone without Tailscale">
          <p class="note">Uses a tunnel of your own Cloudflare account and a hostname of your own domain. Install Cloudflare’s program on this Mac first: <code>brew install cloudflared</code></p>
          <button class="btn" onclick={() => void load()}><Icon name="refresh" size={12} /> Check again</button>
        </EmptyState>
      {:else if !ready}
        <EmptyState icon="globe" variant="panel" title="For a phone without Tailscale"
          body="Uses a tunnel of your own Cloudflare account and a hostname of your own domain. Setting it up turns nothing on.">
          {#if tunnel.can_manage}<button class="btn" onclick={edit}>Set up…</button>
          {:else}<p class="note">Only the Otto owner can set it up, at this Mac.</p>{/if}
        </EmptyState>
      {:else}
        <div class="tn-row">
          <Badge tone={badge.tone} label={badge.label} live={badge.live} testid="tunnel-state" />
          <a class="mono url" dir="ltr" href="https://{tunnel.hostname}" target="_blank" rel="noopener noreferrer">https://{tunnel.hostname}</a>
          {#if tunnel.can_manage}
            <span class="end">
              {#if tunnel.enabled}
                <button class="btn danger" disabled={!!busy} onclick={() => void turn(false)}>{busy === 'turn' ? 'Turning off…' : 'Turn off'}</button>
              {:else}
                <button class="btn" disabled={!!busy || !tunnel.installed} onclick={() => void turn(true)}>{busy === 'turn' ? 'Turning on…' : 'Turn on…'}</button>
              {/if}
            </span>
          {/if}
        </div>
        {#if !tunnel.installed}<p class="note warn"><Icon name="warning" size={12} /> cloudflared isn’t on this Mac any more. Install it again: <code>brew install cloudflared</code></p>{/if}
        {#if tunnel.enabled && tunnel.detail}<p class="note" class:bad={tunnel.state === 'failed'}>{tunnel.detail}</p>{/if}
        {#if tunnel.enabled && tunnel.state === 'connected'}
          <div class="tn-row">
            <p class="note" class:bad={tunnel.reachable === false}>
              {#if tunnel.reachable}<Icon name="check" size={12} /> The hostname leads to this Otto.
              {:else if tunnel.reachable === false}{tunnel.reach_detail ?? 'The hostname doesn’t lead to this Otto.'}
              {:else}Check that the hostname leads to this Otto before you pair a phone.{/if}
            </p>
            {#if tunnel.can_manage}<button class="btn small end" disabled={!!busy} onclick={() => void act('check', 'Couldn’t check the hostname', () => phoneApi.checkTunnel())}>{busy === 'check' ? 'Checking…' : 'Check'}</button>{/if}
          </div>
        {/if}
        {#if tunnel.can_manage}
          <div class="tn-row">
            <p class="note">In Cloudflare, this hostname must point to <code dir="ltr">{tunnel.service}</code></p>
            <span class="end">
              <button class="btn small" disabled={!!busy} onclick={edit}>Change…</button>
              <button class="btn small danger" disabled={!!busy} onclick={() => void remove()}>Remove…</button>
            </span>
          </div>
        {/if}
      {/if}
    {/if}
  </LoadState>
  {#snippet footer()}
    <p class="note">While it is on, the internet can reach only Otto’s pairing page at your hostname. Everything else needs a phone you approved here.</p>
  {/snippet}
</SettingsGroup>

{#if editing && tunnel}
  {@const service = tunnel.service}
  <Modal title="Set up a Cloudflare tunnel" width={540} dismissable={busy !== 'save'} dirty={!!token} onclose={() => { editing = false; token = ''; }}>
    <form id="tunnel-form" onsubmit={(e) => { e.preventDefault(); void saveSetup(); }}>
      <ol>
        <li>In Cloudflare, open Zero Trust → Networks → Tunnels and create a tunnel for Otto. One of its own is best: every hostname of the tunnel is served from this Mac.</li>
        <li>Add a public hostname and leave its HTTP Host header as it is. Its service is <code dir="ltr">{service}</code>
          <button type="button" class="icon-btn" aria-label="Copy the service address" title="Copy" onclick={() => void copyWithToast(service, 'Service address')}><Icon name="copy" size={13} /></button></li>
        <li>Copy the tunnel’s token. You don’t need to install the connector: Otto runs it.</li>
      </ol>
      <div class="field">
        <label for="tunnel-host">Public hostname</label>
        <input id="tunnel-host" class="input" dir="ltr" inputmode="url" autocomplete="off" autocapitalize="off" spellcheck="false" placeholder="otto.example.com" bind:value={hostname} />
      </div>
      <div class="field">
        <label for="tunnel-token">Tunnel token</label>
        <input id="tunnel-token" class="input" type="password" dir="ltr" autocomplete="off" placeholder={tunnel.has_token ? 'Stored. Leave empty to keep it' : 'eyJ…'} bind:value={token} />
        <span class="hint">Kept in your Keychain, and never shown again. You can paste the whole install command.</span>
      </div>
      {#if formError}<p class="note bad" data-testid="tunnel-error">{formError}</p>{/if}
    </form>
    {#snippet footer()}
      <button class="btn" disabled={busy === 'save'} onclick={() => { editing = false; token = ''; }}>Cancel</button>
      <button class="btn primary" type="submit" form="tunnel-form" disabled={!!busy || !hostname.trim() || (!token.trim() && !tunnel?.has_token)}>{busy === 'save' ? 'Saving…' : 'Save'}</button>
    {/snippet}
  </Modal>
{/if}

<style>
  .tn-row { display: flex; align-items: center; flex-wrap: wrap; gap: 8px; }
  .tn-row .note { flex: 1 1 200px; }
  .end { display: inline-flex; gap: 8px; margin-inline-start: auto; }
  .url { min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-s); }
  .note { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); overflow-wrap: anywhere; }
  .note :global(svg) { vertical-align: middle; }
  .warn { color: var(--warning); }
  .bad { color: var(--danger); }
  code { font-family: var(--font-mono); font-size: var(--fs-xs); }
  ol { margin: 0 0 14px; padding-inline-start: 20px; font-size: var(--fs-s); line-height: 1.5; color: var(--text-dim); }
  li + li { margin-block-start: 6px; }
</style>
