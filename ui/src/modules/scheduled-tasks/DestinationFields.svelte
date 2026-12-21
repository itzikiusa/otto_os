<script lang="ts">
  import { onMount } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { api } from '../../lib/api/client';
  import { router } from '../../lib/router.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { EmailSenderResp, Integration } from '../../lib/api/types';

  let { fDestType=$bindable(), fChatId=$bindable(), fEmailTo=$bindable(), fUrl=$bindable(), fieldError }: {
    fDestType: 'none'|'slack'|'telegram'|'email'|'webhook'; fChatId:string; fEmailTo:string; fUrl:string;
    fieldError: {id:string; message:string} | null;
  } = $props();
  /** Offer every destination while integration and sender readiness are unknown. */
  let destReady = $state<{ slack: boolean; telegram: boolean; email: boolean } | null>(null);
  async function loadDestReady(): Promise<void> {
    const wsId = ws.currentId;
    if (!wsId) return;
    const [intg, sender] = await Promise.all([
      api.get<Integration[]>(`/workspaces/${encodeURIComponent(wsId)}/integrations`).catch(() => null),
      api.get<EmailSenderResp>('/email-sender').catch(() => null),
    ]);
    if (ws.currentId !== wsId) return;
    const chan = (c: string) =>
      intg ? intg.some((i) => i.channel === c && i.enabled && i.has_bot_token) : true;
    destReady = { slack: chan('slack'), telegram: chan('telegram'), email: sender ? sender.verified === true : true };
  }
  /** A destination that is known NOT to be set up (the current pick of an
   *  edited task stays selectable so its form still reads true). */
  function destBlocked(d: 'slack' | 'telegram' | 'email'): boolean {
    return destReady !== null && !destReady[d] && fDestType !== d;
  }
  onMount(() => { void loadDestReady(); });
</script>
    <div class="frow">
      <!-- A div, not a <label>: the hints and their buttons sat inside the
           label and became part of the select's accessible name. -->
      <div class="field">
        <label for="sched-dest-type">Destination</label>
        <select id="sched-dest-type" class="input" bind:value={fDestType} aria-describedby="sched-dest-hint-ch sched-dest-hint-email">
          <option value="none">None (store only)</option>
          <option value="slack" disabled={destBlocked('slack')}>Slack{destBlocked('slack') ? ' — not set up' : ''}</option>
          <option value="telegram" disabled={destBlocked('telegram')}>Telegram{destBlocked('telegram') ? ' — not set up' : ''}</option>
          <option value="email" disabled={destBlocked('email')}>Email{destBlocked('email') ? ' — not set up' : ''}</option>
          <option value="webhook">HTTP webhook</option>
        </select>
        {#if destReady && (!destReady.slack || !destReady.telegram)}
          <span id="sched-dest-hint-ch" class="field-hint" class:bad={(fDestType === 'slack' && !destReady.slack) || (fDestType === 'telegram' && !destReady.telegram)}>
            {fDestType === 'slack' && !destReady.slack ? 'Slack isn’t set up for this workspace.' : fDestType === 'telegram' && !destReady.telegram ? 'Telegram isn’t set up for this workspace.' : 'Slack / Telegram need a workspace integration.'}
            <button type="button" class="btn small ghost" onclick={() => router.go('settings/channels')}>Set up in Settings → Slack, Telegram & webhooks</button>
          </span>
        {/if}
        {#if destReady && !destReady.email}
          <span id="sched-dest-hint-email" class="field-hint" class:bad={fDestType === 'email'}>
            Email needs a verified sender.
            <button type="button" class="btn small ghost" onclick={() => router.go('settings/sharing')}>Set up in Settings → Sharing</button>
          </span>
        {/if}
      </div>
      {#if fDestType === 'slack' || fDestType === 'telegram'}
        <label class="field">
          <span>Chat / channel id (optional)</span>
          <input dir="ltr" class="input" bind:value={fChatId} placeholder="defaults to the integration channel" />
        </label>
      {:else if fDestType === 'email'}
        <label class="field">
          <span>Send to (email)</span>
          <input id="sched-email" dir="ltr" class="input" type="email" bind:value={fEmailTo} placeholder="you@example.com"
            aria-invalid={fieldError?.id === 'sched-email'}
            aria-describedby={fieldError?.id === 'sched-email' ? 'sched-email-err' : undefined} />
          {#if fieldError?.id === 'sched-email'}<small id="sched-email-err" class="field-hint bad" use:announceShown={{ text: fieldError.message, assertive: true }}>{fieldError.message}</small>{/if}
        </label>
      {:else if fDestType === 'webhook'}
        <label class="field">
          <span>Webhook URL</span>
          <input id="sched-webhook" dir="ltr" class="input" type="url" bind:value={fUrl} placeholder="https://…"
            aria-invalid={fieldError?.id === 'sched-webhook'}
            aria-describedby={fieldError?.id === 'sched-webhook' ? 'sched-webhook-err' : undefined} />
          {#if fieldError?.id === 'sched-webhook'}<small id="sched-webhook-err" class="field-hint bad" use:announceShown={{ text: fieldError.message, assertive: true }}>{fieldError.message}</small>{/if}
        </label>
      {/if}
    </div>

<style>
  .frow { display: flex; gap: 12px; flex-wrap: wrap; }
  /* Shared .field (app.css); the form's gap spaces the rows, so no bottom margin. */
  .frow .field { flex: 1; min-inline-size: 180px; }
  .field { margin-block-end: 0; font-size: var(--fs-s); color: var(--text); min-inline-size: 0; }
  .field > span, .field > label { color: var(--text-dim); font-weight: 500; }
  .field :global(.input) { inline-size: 100%; }
  .field .field-hint { color: var(--text-dim); font-size: var(--fs-xs); display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .field .field-hint.bad { color: var(--danger); }
</style>
