<script lang="ts">
  import { onDestroy } from 'svelte';
  import { authedResponse } from '../lib/api/client';
  import { phoneApi } from '../lib/api/phone';
  import type { PhoneDesktopOpenReceipt } from '../lib/api/types/phone-operations';
  import { newId } from '../lib/id';
  import { confirmer } from '../lib/confirm.svelte';
  import type { InvestigationLocation } from '../lib/phoneInvestigation';
  import { createRemoteActionGuard } from '../lib/remoteComputer';
  import { phoneDevice } from '../lib/stores/phoneDevice.svelte';
  import { ws } from '../lib/stores/workspace.svelte';
  import { toasts } from '../lib/toast.svelte';
  import { createDesktopOpenDispatcher } from '../lib/phone/lightModeFlow';
  import { currentRoute } from './lightOrigin';

  // The gate keys this action by route, device and workspace. An explicit
  // retry after a lost response must reuse both identity and idempotency key.
  let { target, workspaceId, raw }: { target: InvestigationLocation; workspaceId: string; raw: string } = $props();
  let pending = $state(false);
  let sent = $state(false);
  let disposed = false;
  const guard = createRemoteActionGuard(null);
  const dispatcher = createDesktopOpenDispatcher(guard);
  const key = newId();
  onDestroy(() => { disposed = true; });

  function current(): boolean {
    return !disposed && phoneDevice.isPairedPhone && ws.currentId === workspaceId && currentRoute() === raw;
  }

  async function open() {
    if (pending || sent || !current()) return;
    // A pending POST can outlive the gate. Keep its exact coordinates even
    // when another route (or a mode toggle) has already unmounted this view.
    const destination = target;
    const workspace = workspaceId;
    pending = true;
    try {
      const machine = await phoneApi.identity(location.origin);
      if (!current()) return;
      if (!guard.activeIdentity) guard.reselectMachine(machine);
      else guard.onReconnect(machine);
      if (guard.requiresReselection) {
        toasts.info('The Mac changed. Select the computer again.');
        return;
      }
      const detail = [destination.route, destination.file_path, destination.line && 'Line ' + destination.line, destination.anchor].filter(Boolean).join(' · ');
      const ok = await confirmer.ask('Open this location in Otto on your paired Mac?', {
        title: 'Open on Mac?', confirmLabel: 'Open on Mac',
        detail: { label: ws.current?.name ?? workspace, text: detail, audience: machine.origin },
      });
      if (!ok || !current()) return;
      const result = await dispatcher.openOnMac({
        machine, workspaceId: workspace, route: destination.route, filePath: destination.file_path,
        line: destination.line, anchor: destination.anchor, idempotencyKey: key,
      }, async ({ headers, signal, body }) => {
        const response = await authedResponse('/phone/open-on-mac', {
          method: 'POST', headers, signal, contentType: 'application/json', body: JSON.stringify(body),
        });
        const receipt: PhoneDesktopOpenReceipt = await response.json();
        if (!receipt.request_id || receipt.machine_id !== machine.machineId ||
            receipt.workspace_id !== workspace || receipt.route !== destination.route) throw new Error('Unexpected receipt');
      });
      if (!result.dispatched) throw new Error('No receipt');
      sent = true;
      toasts.success('Sent to your Mac');
    } catch {
      if (current()) toasts.info('Couldn’t confirm delivery. Check the connection and retry.');
    } finally {
      pending = false;
    }
  }
</script>

<button class="btn ghost" type="button" disabled={pending || sent} onclick={open}>
  {pending ? 'Sending…' : sent ? 'Sent to Mac' : 'Open on Mac'}
</button>

<style>
  button { min-block-size: 44px; }
</style>
