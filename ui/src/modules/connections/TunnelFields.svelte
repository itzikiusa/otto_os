<script lang="ts">
  // The DB kinds' SSH-tunnel fields (params.ssh): host, port, user, jump
  // host(s) and identity file. Split out of ConnectionForm (over its size
  // budget); the form keeps the toggle, the frame and buildParams.
  import PathField from '../../lib/components/PathField.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { connectionList } from '../../lib/stores/connectionList.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import type { Connection } from '../../lib/api/types';

  interface Props {
    host: string;
    port: string;
    user: string;
    /** `params.ssh.proxy_jump` — `ssh -J`; comma-separated hops. */
    jump: string;
    identity: string;
  }
  let {
    host = $bindable(''),
    port = $bindable(''),
    user = $bindable(''),
    jump = $bindable(''),
    identity = $bindable(''),
  }: Props = $props();

  const sshConnections = $derived(connectionList.rows.filter((c) => c.kind === 'ssh'));

  async function applySsh(c: Connection): Promise<void> {
    const current = connectionList.captureRevision(c);
    const signature = () => JSON.stringify([host, port, user, jump, identity]);
    const original = signature();
    if ([host, port, user, jump, identity].some(Boolean)) {
      const ok = await confirmer.ask(
        'Replace the Database Explorer tunnel with the host, port, user, key and jump chain from ' + c.name + '? The terminal route stays unchanged.',
        { title: 'Replace tunnel settings?', confirmLabel: 'Copy settings' },
      );
      if (!ok || !current() || original !== signature()) return;
    }
    const p = (c.params ?? {}) as Record<string, unknown>;
    host = p.host != null ? String(p.host) : '';
    port = p.port != null && String(p.port) !== '' ? String(p.port) : '';
    user = p.user != null ? String(p.user) : '';
    jump = p.jump != null ? String(p.jump) : '';
    identity = p.identity_file != null ? String(p.identity_file) : '';
  }

  function openSshPicker(e: MouseEvent): void {
    ctxMenu.show(
      e,
      sshConnections.map((c) => {
        const p = (c.params ?? {}) as Record<string, unknown>;
        const hint = [p.user ? `${p.user}@` : '', p.host ? String(p.host) : ''].join('');
        return {
          label: c.name,
          hint: hint || undefined,
          icon: 'terminal',
          action: () => applySsh(c),
        };
      }),
      { filter: sshConnections.length > 8, filterPlaceholder: 'Find SSH connection' },
    );
  }
</script>

{#if sshConnections.length > 0}
  <div class="tun-pick-row">
    <button
      type="button"
      class="btn small ghost"
      aria-haspopup="menu"
      onclick={openSshPicker}
      title="Copy host, port, user, jump host and identity file from a saved SSH connection"
    >
      <Icon name="terminal" size={12} /> Fill from saved SSH connection <Icon name="chevronDown" size={12} />
    </button>
  </div>
{/if}

<div class="tun-row">
  <div class="field grow">
    <label for="cf-tun-host">Tunnel host</label>
    <input dir="ltr" id="cf-tun-host" class="input mono" bind:value={host} placeholder="bastion.example.com" spellcheck="false" />
    {#if !host.trim()}
      <span class="hint">Required — without a host the tunnel isn’t saved.</span>
    {/if}
  </div>
  <div class="field port">
    <label for="cf-tun-port">Port <span class="dim">(opt)</span></label>
    <input id="cf-tun-port" class="input mono" type="number" bind:value={port} placeholder="22" />
  </div>
</div>
<div class="field">
  <label for="cf-tun-user">Tunnel user <span class="dim">(optional)</span></label>
  <input dir="ltr" id="cf-tun-user" class="input mono" bind:value={user} placeholder="ec2-user" spellcheck="false" />
</div>
<div class="field">
  <label for="cf-tun-jump">Jump host <span class="dim">(optional)</span></label>
  <input dir="ltr" id="cf-tun-jump" class="input mono" bind:value={jump} placeholder="user@bastion:22" spellcheck="false" />
  <span class="hint">Reached before the tunnel host. Comma-separate several hops.</span>
</div>
<div class="field">
  <label for="cf-tun-identity">Identity file <span class="dim">(optional)</span></label>
  <PathField bind:value={identity} files>
    <input dir="ltr" id="cf-tun-identity" class="input mono" bind:value={identity} placeholder="~/.ssh/id_rsa" spellcheck="false" />
  </PathField>
  <span class="hint">Key file must be private (<span class="mono">chmod 600</span>) or ssh ignores it.</span>
</div>

<style>
  .tun-pick-row {
    display: flex;
    justify-content: flex-end;
    margin-block-end: var(--sp-1);
  }
  .tun-row {
    display: flex;
    gap: 12px;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .port {
    flex: 0 0 90px;
  }
</style>
