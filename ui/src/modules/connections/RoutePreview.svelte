<script lang="ts">
  import type { Connection, ConnectionKind, DbTestResult, TestConnectionResp } from '../../lib/api/types';
  import { api } from '../../lib/api/client';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { describeRoutes, terminalProbe } from './connectionRoutes';

  let { params, kind, existing, secret, explorerMissing, terminalMissing }: {
    params: Connection['params']; kind: ConnectionKind; existing: Connection | null;
    secret: string; explorerMissing: boolean; terminalMissing: boolean;
  } = $props();
  const paths = $derived(describeRoutes(params));
  const signature = $derived(JSON.stringify([params, secret, kind, ws.currentId, existing?.id, terminalMissing]));
  let testing = $state(false);
  let result = $state.raw<{ signature: string; text: string; ok: boolean } | null>(null);
  async function testTerminal() {
    if (testing || terminalMissing) return;
    const revision = signature;
    testing = true;
    result = null;
    try {
      const probe = terminalProbe(params);
      if (probe.ssh) {
        // The terminal lets OpenSSH choose the port. Driver tunnels always
        // pass -p, so resolve aliases before constructing the temporary route.
        const settings = await api.post<TestConnectionResp>('/connections/unsaved/test?inspect=ssh_config', {
          workspace_id: ws.currentId, kind: 'ssh', params: probe.ssh,
        });
        if (signature !== revision) return;
        const port = settings.inspection?.port;
        if (!settings.ok || !port || !Number.isInteger(port) || port < 1 || port > 65535) {
          throw new Error('Couldn’t determine the SSH port. The terminal route was not tested.');
        }
        probe.ssh = { ...probe.ssh, port };
      }
      const r = await api.post<DbTestResult>('/connections/unsaved/db/test', {
        workspace_id: ws.currentId, connection_id: existing?.id, kind, params: probe, secret: secret || undefined,
      });
      if (signature === revision) result = { signature: revision, text: r.ok ? 'Terminal route reached the database.' : r.message, ok: r.ok };
    } catch (error) {
      if (signature === revision) result = { signature: revision, text: loadErrorText(error), ok: false };
    } finally { testing = false; }
  }
</script>

<section class="routes" aria-label="Connection routes">
  <div><strong>Database Explorer</strong>
    <span dir="ltr">{explorerMissing ? 'Enter a tunnel host' : paths.explorer.join(' → ') || 'Direct'}</span>
    <span>Destination DNS · {explorerMissing ? 'Unknown' : paths.explorer.length ? 'Tunnel host' : 'This Mac'}</span>
  </div>
  <div><strong>Terminal</strong>
    <span dir="ltr">{terminalMissing ? 'Enter a jump host' : paths.terminal.join(' → ') || 'Direct'}</span>
    <span>Destination DNS · {terminalMissing ? 'Unknown' : paths.terminal.length ? 'Jump host' : 'This Mac'}</span>
  </div>
  <p>Test checks Database Explorer. The terminal route check uses the database driver{paths.terminal.length ? ' through a temporary forward on the jump host' : ' on this Mac'}. It does not start the terminal client.</p>
  <button type="button" class="btn small" disabled={testing || terminalMissing} onclick={testTerminal}>
    {testing ? 'Testing terminal route…' : 'Test terminal route'}
  </button>
  <span role="status" class:failed={result && !result.ok}>{result?.signature === signature ? result.text : ''}</span>
</section>

<style>
  .routes { display: grid; grid-template-columns: repeat(auto-fit,minmax(min(160px,100%),1fr)); gap: var(--sp-4); align-items: start; font-size: var(--fs-s); overflow-wrap: anywhere; }
  .routes div { display: grid; gap: var(--sp-2); }
  .routes div span:last-child, p { color: var(--text-dim); }
  p { grid-column: 1 / -1; margin: 0; }
  button { justify-self: start; }
  .failed { color: var(--danger); }
  @media (max-width: 1024px) { button { min-block-size: 44px; } }
</style>
