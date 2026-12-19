<script lang="ts">
  import { announceShown } from '../../lib/announce.svelte';
  import type { PhoneAccessStatus } from '../../lib/api/types';
  import { copyWithToast } from '../../lib/clipboard';
  import Icon from '../../lib/components/Icon.svelte';
  import { isDesktopApp } from '../../lib/desktop';
  import { openExternal } from '../../lib/external';
  import { daemonStatus } from './daemonStatus.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { isTailscaleServe, tailnetIPv4 } from '../../lib/remoteComputer';
  import Badge from '../../lib/components/Badge.svelte';

  let { status, loading, target, onrefresh }: {
    status: PhoneAccessStatus;
    loading: boolean;
    target: string | null;
    onrefresh: () => void;
  } = $props();
  let dns = $state<'checking' | 'ok' | 'failed' | 'unknown'>('unknown');
  const origin = $derived(target ?? (status.self_name ? 'https://' + status.self_name : null));
  const diagnostic = $derived(`${dns === 'checking' ? 'Checking' : dns === 'ok' ? 'Resolved' : 'Couldn’t resolve'} ${origin}`);
  const posture = $derived(auth.isRoot ? daemonStatus.posture : null);
  const ip = $derived(tailnetIPv4(status.self_ips));
  const direct = $derived(ip && posture?.network_listener && posture.network_listener_port && posture.network_certificate_sha256
    ? { url: 'https://' + ip + ':' + posture.network_listener_port, pin: posture.network_certificate_sha256 } : null);
  const shareUrl = $derived(status.serving?.https ? status.serving.url : null);

  // Check the system resolver locally. No request or sign-in goes to a peer.
  $effect(() => {
    const name = origin;
    dns = 'unknown';
    if (loading || !isDesktopApp || !status.logged_in || !isTailscaleServe(name)) return;
    let active = true;
    dns = 'checking';
    const timer = setTimeout(async () => {
      try {
        const { invoke } = await import('#desktop/core');
        if (!active) return;
        const result = await invoke<boolean>('check_tailscale_dns', { origin: name });
        if (active) dns = result === true ? 'ok' : result === false ? 'failed' : 'unknown';
      } catch {
        if (active) dns = 'unknown';
      }
    }, 250);
    return () => { active = false; clearTimeout(timer); };
  });
</script>

<section aria-label="Tailscale setup">
  <div class="line">
    <strong>{isDesktopApp ? 'This Mac' : 'Mac running Otto'}</strong>
    <Badge tone={status.logged_in ? 'ok' : 'info'} label={!status.installed ? 'Not installed' : status.logged_in ? 'Connected' : 'Not connected'} />
    <button class="btn small" disabled={loading} onclick={onrefresh}><Icon name="refresh" size={13} /> Check again</button>
  </div>
  {#if !status.installed}
    <p>Install Tailscale on both Macs and sign in to the same tailnet.</p>
    <div><button class="btn" onclick={() => void openExternal('https://tailscale.com/download/mac')}>Get Tailscale for Mac <Icon name="external" size={12} /></button></div>
  {:else if !status.logged_in}
    <p>Open Tailscale in the menu bar, sign in and connect. Use the same tailnet on both Macs.</p>
  {:else}
    <strong>Direct IP · no DNS required</strong>
    <p>Choose the other Mac’s IP below. Use its network listener port and verify its SHA-256 fingerprint. Both Macs can leave Tailscale DNS off.</p>
    {#if direct}
      <div class="line"><bdi dir="ltr">{direct.url}</bdi>
        <button class="btn small" onclick={() => void copyWithToast(direct.url, 'Tailscale IP address')}>Copy this Mac’s IP address</button>
      </div>
      <div class="line"><code dir="ltr">{direct.pin}</code>
        <button class="btn small" onclick={() => void copyWithToast(direct.pin, 'Certificate fingerprint')}>Copy fingerprint</button>
      </div>
    {:else if auth.isRoot}
      <p>To accept direct connections, <a href="#/settings/daemon">check the network listener</a> on the destination Mac. Enabling it can also expose Otto on the LAN.</p>
    {/if}
    <strong>Tailscale Serve · HTTPS name</strong>
    {#if status.magic_dns === false}
      <p>MagicDNS is off. Ask your tailnet administrator to enable it for connections by name.</p>
      <div><button class="btn small" onclick={() => void openExternal('https://login.tailscale.com/admin/dns')}>DNS settings <Icon name="external" size={12} /></button></div>
    {:else if dns !== 'unknown'}
      <p use:announceShown={diagnostic} class:warn={dns === 'failed'}>{diagnostic}</p>
    {/if}
    {#if dns === 'failed'}
      <p>Use Direct IP above to keep DNS off. To use names instead, check the name and enable Tailscale DNS on the connecting Mac. This optional command allows the tailnet to manage DNS on this Mac.</p>
      <div class="line">
        <code>tailscale set --accept-dns</code>
        <button class="btn small" onclick={() => void copyWithToast('tailscale set --accept-dns', 'DNS command')}>Copy command</button>
      </div>
    {/if}
    <p>On the destination Mac, open Settings → Phone access and turn on serving. Copy the HTTPS address there. On the connecting Mac, paste it above or choose an online Mac below.</p>
    {#if shareUrl}
      <div class="line">
        <span>This Mac serves Otto at <bdi dir="ltr">{shareUrl}</bdi></span>
        <button class="btn small" onclick={() => void copyWithToast(shareUrl, 'Otto address')}>Copy address</button>
      </div>
    {:else}
      {#if status.serving}<p>This Mac serves HTTP only. Enable HTTPS certificates in the tailnet DNS settings to use Serve in Otto.</p>{/if}
      <div><a href="#/settings/phone-access">Configure serving on this Mac</a></div>
    {/if}
  {/if}
</section>

<style>
  section { display: grid; gap: var(--sp-3); margin-block: var(--sp-4); padding: var(--sp-4); border: 1px solid var(--separator); border-radius: var(--sp-3); font-size: var(--fs-s); overflow-wrap: anywhere; }
  .line { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); }
  .line button { margin-inline-start: auto; }
  strong { font-weight: 600; }
  p { margin: 0; color: var(--text-dim); line-height: 1.5; }
  a { color: var(--accent-text); }
  .warn { color: var(--warning); }
  @media (max-width: 640px) { button, a { min-block-size: 44px; display: inline-flex; align-items: center; } }
</style>
