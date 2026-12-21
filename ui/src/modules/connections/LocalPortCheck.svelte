<script lang="ts">
  import { api } from '../../lib/api/client';
  import type { TestConnectionResp } from '../../lib/api/types';
  import { loadErrorText } from '../../lib/loadError';

  let { workspaceId, port, temporary }: { workspaceId: string; port: number; temporary: () => void } = $props();
  let busy = $state(false);
  let result = $state.raw<{ port: number; ok: boolean; text: string } | null>(null);
  async function check() {
    const requested = port;
    if (busy) return;
    busy = true;
    result = null;
    try {
      const r = await api.post<TestConnectionResp>('/connections/unsaved/test?inspect=local_port', {
        workspace_id: workspaceId, kind: 'ssh', params: { local_port: requested },
      });
      result = { port: requested, ok: r.ok, text: r.message };
    } catch (err) {
      result = { port: requested, ok: false, text: loadErrorText(err) };
    } finally { busy = false; }
  }
</script>
<div class="port-check">
  <button type="button" class="btn small" onclick={check} disabled={busy || !Number.isInteger(port) || port < 1024 || port > 65535}>{busy ? 'Checking…' : 'Check local port'}</button>
  <button type="button" class="btn small ghost" onclick={temporary}>Use temporary port</button>
  <span role="status" class:failed={!result?.ok}>{result?.port === port ? result.text : ''}</span>
</div>
<style>
  .port-check { display: flex; flex-wrap: wrap; align-items: center; gap: var(--sp-3); font-size: var(--fs-s); }
  .failed { color: var(--danger); }
  @media (max-width: 1024px) { button { min-block-size: 44px; } }
</style>
