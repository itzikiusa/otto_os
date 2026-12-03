<script lang="ts">
  // Triggers configuration panel: list, add, toggle and delete workflow
  // triggers (schedule / webhook / event).  Shown in the workflow inspector
  // sidebar when the "Triggers" tab is active.
  import { onDestroy } from 'svelte';
  import { toastError } from '../../lib/toastError';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Switch from '../../lib/components/Switch.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { api, baseUrl } from '../../lib/api/client';
  import { liveQuery, type LiveEvent } from '../../lib/live';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { confirmOutward, destWho } from '../../lib/confirmOutward';
  import type { WorkflowTrigger, TriggerKind } from '../../lib/api/types';
  import { buildTriggerSpec, chatBindingHow, defaultTriggerForm, formFromTrigger, EVENT_KINDS } from './triggerForm';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import { cadenceLabel, cronHuman } from '../../lib/cadence';
  import TriggerStatus from './TriggerStatus.svelte';
  import ScheduledByTasks from './ScheduledByTasks.svelte';

  const CRON_PRESETS = [
    { label: 'Every 15m', expr: '*/15 * * * *' },
    { label: 'Hourly', expr: '0 * * * *' },
    { label: 'Daily 9am', expr: '0 9 * * *' },
    { label: 'Weekdays 9am', expr: '0 9 * * 1-5' },
  ] as const;

  interface Props {
    workflowId: string;
    workflowName?: string;
    triggers: WorkflowTrigger[];
    ontriggers?: (ts: WorkflowTrigger[]) => void;
  }

  let { workflowId, workflowName = '', triggers = $bindable([]), ontriggers }: Props = $props();

  // A copy-paste chat (Slack/Telegram) message that triggers THIS workflow by
  // name. Name is pre-filled; the rest are placeholders the user fills in. Copy
  // it, paste it into a channel where the bot lives, and pin it for reuse. The
  // bot mention is per-workspace (set in the Slack/Telegram client), so it's a
  // placeholder here — the parser keys off `Action: Workflow`, not the mention.
  const chatSnippet = $derived(
    `@<your-bot>\n` +
      `Action: Workflow\n` +
      `Name: ${workflowName || '<workflow name>'}\n` +
      `Msg: what you want done — instructions for the agents\n` +
      `Jira ticket:\n` +
      `Working Directory: /abs/path/to/repo\n` +
      `Branch: <base branch>, create wt from it\n` +
      `Relevant Info: ~/other/repo\n` +
      `Goals:\n` +
      `  - goal 1\n` +
      `  - under 20 minutes`,
  );
  let alive = true;
  let copiedTimer: ReturnType<typeof setTimeout> | null = null;
  onDestroy(() => {
    alive = false;
    if (copiedTimer) {
      clearTimeout(copiedTimer);
      copiedTimer = null;
    }
  });
  let copied = $state(false);
  async function copyChat(): Promise<void> {
    try {
      await copyTextOrThrow(chatSnippet);
      copied = true;
      if (copiedTimer) clearTimeout(copiedTimer);
      copiedTimer = setTimeout(() => {
        copied = false;
        copiedTimer = null;
      }, 1500);
    } catch {
      toasts.error('Couldn’t copy to the clipboard', 'Select the text and copy it manually.');
    }
  }

  /** A webhook trigger's full URL — the token in the path IS the credential
   *  (no bearer needed), so it could not be used from the UI before: the row
   *  showed only the token's first 8 characters. */
  function webhookUrl(t: WorkflowTrigger): string | null {
    const tok = t.spec?.token;
    if (typeof tok !== 'string' || !tok) return null;
    return `${baseUrl()}/api/v1/workflows/${encodeURIComponent(workflowId)}/webhook/${encodeURIComponent(tok)}`;
  }

  async function copyWebhook(t: WorkflowTrigger): Promise<void> {
    const url = webhookUrl(t);
    if (!url) return;
    try {
      await copyTextOrThrow(url);
      toasts.success('Webhook URL copied', 'Anyone with this URL can start the workflow — keep it private.');
    } catch {
      toasts.error('Couldn’t copy to the clipboard', 'Select the text and copy it manually.');
    }
  }

  async function copyWebhookCurl(t: WorkflowTrigger): Promise<void> {
    const url = webhookUrl(t);
    if (!url) return;
    const cmd = `curl -sS -X POST '${url.replace(/'/g, `'\\''`)}' -H 'Content-Type: application/json' -d '{}'`;
    try {
      await copyTextOrThrow(cmd);
      toasts.success('Webhook curl copied', 'Anyone with this token can start the workflow — keep it private.');
    } catch {
      toasts.error('Couldn’t copy to the clipboard', 'Select the text and copy it manually.');
    }
  }

  let adding = $state(false);
  let form = $state(defaultTriggerForm());
  let editingId = $state<string | null>(null);
  let originalSpec: Record<string, unknown> = {};
  let preview = $state<string[] | null>(null);
  let previewTimezone = $state('UTC');
  let previewing = $state(false);
  function edit(t?: WorkflowTrigger): void {
    editingId = t?.id ?? null;
    originalSpec = t ? { ...(t.spec as Record<string, unknown>) } : {};
    form = t ? formFromTrigger(t) : defaultTriggerForm();
    preview = null;
    adding = true;
  }
  let previewAc: AbortController | null = null;
  let previewSeq = 0;

  async function previewTrigger(): Promise<void> {
    previewAc?.abort();
    const ac = new AbortController();
    previewAc = ac;
    const seq = ++previewSeq;
    previewing = true;
    const timezone = form.timezone;
    try {
      const result = await api.post<{ next_fire_times: string[] }>(
        `/workflows/${workflowId}/triggers/preview`,
        { kind: form.kind, spec: buildSpec() },
        ac.signal,
      );
      if (!alive || ac.signal.aborted || seq !== previewSeq) return;
      previewTimezone = timezone;
      preview = result.next_fire_times;
    } catch (e) {
      if (alive && !ac.signal.aborted && seq === previewSeq) toastError('Couldn’t preview the trigger', e);
    } finally {
      if (alive && seq === previewSeq) previewing = false;
    }
  }

  // Auto-debounced preview of the next 3 fires whenever a schedule form changes.
  $effect(() => {
    const sig = JSON.stringify({
      adding,
      kind: form.kind,
      cadence: form.cadence,
      everyMin: form.everyMin,
      atTime: form.atTime,
      weekday: form.weekday,
      cron: form.cron,
      timezone: form.timezone,
    });
    void sig;
    previewAc?.abort();
    previewAc = null;
    preview = null;
    previewing = false;
    if (!adding || form.kind !== 'schedule') return;
    if (form.cadence === 'cron' && form.cron.trim().split(/\s+/).length !== 5) return;
    const timezone = form.timezone;
    let spec: Record<string, unknown>;
    try {
      spec = buildSpec();
    } catch {
      return;
    }
    const ac = new AbortController();
    previewAc = ac;
    const seq = ++previewSeq;
    const timer = setTimeout(() => {
      if (ac.signal.aborted || !alive || seq !== previewSeq) return;
      previewing = true;
      api
        .post<{ next_fire_times: string[] }>(`/workflows/${workflowId}/triggers/preview`, { kind: form.kind, spec }, ac.signal)
        .then((result) => {
          if (ac.signal.aborted || !alive || seq !== previewSeq) return;
          previewTimezone = timezone;
          preview = result.next_fire_times.slice(0, 3);
        })
        .catch(() => {})
        .finally(() => {
          if (alive && seq === previewSeq) previewing = false;
        });
    }, 450);
    return () => {
      clearTimeout(timer);
      ac.abort();
      if (previewAc === ac) previewAc = null;
      if (seq === previewSeq) previewing = false;
    };
  });

  let saving = $state(false);

  // A failed load is shown inline with Retry (never as "No triggers", which
  // would claim the workflow only runs manually when we simply don't know).
  let loading = $state(true);
  let loadError = $state<string | null>(null);
  async function load(): Promise<void> {
    loading = true;
    try {
      const ts = await api.get<WorkflowTrigger[]>(`/workflows/${workflowId}/triggers`);
      if (!alive) return;
      triggers = ts;
      loadError = null;
      ontriggers?.(ts);
    } catch (e) {
      if (alive) loadError = loadErrorText(e);
    } finally {
      if (alive) loading = false;
    }
  }

  const KIND_LABEL: Record<string, string> = { schedule: 'Schedule', webhook: 'Webhook', event: 'Event', chat: 'Chat binding' };

  $effect(() => {
    if (workflowId) void load();
  });

  // A trigger firing starts a run: refresh "Last fired" on run events instead
  // of only when the panel is reopened (events carry no workflow id, so any
  // run of the workspace counts; rate-capped).
  $effect(() => {
    const id = workflowId;
    const wid = ws.currentId;
    if (!id) return;
    const poller = liveQuery({
      on: ['workflow_run_updated'],
      match: (ev: LiveEvent) => ev.workspace_id === wid,
      fallbackMs: 60_000,
      minIntervalMs: 5_000,
      immediate: false,
      run: async (signal) => {
        const ts = await api.bg.get<WorkflowTrigger[]>(`/workflows/${id}/triggers`, signal);
        if (signal.aborted || !alive) return;
        triggers = ts;
        ontriggers?.(ts);
      },
    });
    return () => poller.stop();
  });

  function buildSpec(): Record<string, unknown> { return buildTriggerSpec(form, originalSpec); }

  function formatPreviewTime(iso: string, tz: string): string {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    const zone = tz.trim() || 'UTC';
    try {
      return d.toLocaleString(undefined, { timeZone: zone });
    } catch {
      return d.toLocaleString();
    }
  }

  function outwardDeliveryInfo(spec: Record<string, unknown>): { key: string; where: string; who: string } | null {
    const ch = typeof spec.result_channel === 'string' ? spec.result_channel.trim() : '';
    const chat = typeof spec.result_chat === 'string' ? spec.result_chat.trim() : '';
    const thread = typeof spec.result_thread === 'string' ? spec.result_thread.trim() : '';
    const webhook = typeof spec.result_webhook === 'string' ? spec.result_webhook.trim() : '';
    const places: string[] = [];
    const audiences: string[] = [];
    if (ch === 'slack' || ch === 'telegram') {
      const target = chat
        ? `${ch === 'slack' ? 'Slack channel' : 'Telegram chat'} ${chat}${thread ? ` (thread ${thread})` : ''}`
        : `the ${ch === 'slack' ? 'Slack' : 'Telegram'} integration’s default channel`;
      places.push(target);
      audiences.push(destWho(ch));
    }
    if (webhook) {
      places.push(`webhook ${webhook}`);
      audiences.push(destWho('webhook'));
    }
    if (!places.length) return null;
    return {
      key: JSON.stringify([ch, chat, thread, webhook]),
      where: places.join(' and '),
      who: audiences.join(' '),
    };
  }

  async function addTrigger(): Promise<void> {
    if (saving) return;
    let spec: Record<string, unknown>;
    try {
      spec = buildSpec();
    } catch (e) {
      toastError(editingId ? 'Couldn’t update the trigger' : 'Couldn’t add the trigger', e);
      return;
    }
    const nextOut = outwardDeliveryInfo(spec);
    const prevOut = editingId ? outwardDeliveryInfo(originalSpec) : null;
    if (nextOut && nextOut.key !== prevOut?.key) {
      const ok = await confirmOutward({
        verb: editingId ? 'Save and deliver' : 'Add and deliver',
        title: 'Deliver workflow results outside Otto?',
        where: nextOut.where,
        what: `The result of every run of “${workflowName || 'this workflow'}” started by this ${(KIND_LABEL[form.kind] ?? form.kind).toLowerCase()} trigger.`,
        who: nextOut.who,
      });
      if (!ok || !alive) return;
    }
    saving = true;
    try {
      const t = editingId
        ? await api.patch<WorkflowTrigger>(`/workflow-triggers/${editingId}`, { spec })
        : await api.post<WorkflowTrigger>(`/workflows/${workflowId}/triggers`, { kind: form.kind, spec, enabled: true });
      if (!alive) return;
      triggers = editingId ? triggers.map((old) => old.id === t.id ? t : old) : [...triggers, t];
      ontriggers?.(triggers);
      adding = false;
      toasts.success(editingId ? 'Trigger updated' : 'Trigger added');
    } catch (e) {
      toastError(editingId ? 'Couldn’t update the trigger' : 'Couldn’t add the trigger', e);
    } finally {
      saving = false;
    }
  }

  async function toggle(t: WorkflowTrigger): Promise<void> {
    try {
      const updated = await api.patch<WorkflowTrigger>(`/workflow-triggers/${t.id}`, {
        enabled: !t.enabled,
      });
      if (!alive) return;
      triggers = triggers.map((x) => (x.id === t.id ? updated : x));
      ontriggers?.(triggers);
    } catch (e) {
      toastError('Couldn’t update the trigger', e);
    }
  }

  // Deleting is irreversible — a webhook trigger's token goes with it, so any
  // external caller breaks — so it asks first, like deleting the workflow.
  // (Pausing is the reversible option: the on/off toggle.)
  async function remove(t: WorkflowTrigger): Promise<void> {
    const ok = await confirmer.ask(
      `Delete this ${(KIND_LABEL[t.kind] ?? t.kind).toLowerCase()} trigger (${describeSpec(t)})?${t.kind === 'webhook' ? ' Its webhook URL stops working.' : ''} To pause it instead, switch it off.`,
      { title: 'Delete trigger', danger: true, confirmLabel: 'Delete trigger' },
    );
    if (!ok) return;
    try {
      await api.del(`/workflow-triggers/${t.id}`);
      if (!alive) return;
      triggers = triggers.filter((x) => x.id !== t.id);
      ontriggers?.(triggers);
      toasts.success('Trigger deleted');
    } catch (e) {
      toastError('Couldn’t delete the trigger', e);
    }
  }

  function describeSpec(t: WorkflowTrigger): string {
    const s = t.spec as Record<string, unknown>;
    if (t.kind === 'schedule') {
      const c = s.cadence as string | undefined;
      // The shared label (ux-design-2-04): "Every day", not "every 1440 min".
      if (c && ['interval', 'daily', 'weekly', 'cron', 'once'].includes(c)) {
        return cadenceLabel(s, typeof s.timezone === 'string' ? s.timezone : 'UTC', { cronWords: true });
      }
      return 'Custom schedule';
    }
    if (t.kind === 'webhook') {
      const tok = s.token as string | undefined;
      return tok ? `token: ${tok.slice(0, 8)}…` : 'token pending';
    }
    if (t.kind === 'event') return `on ${s.event_kind ?? 'event'}`;
    if (t.kind === 'chat') {
      const ch = (s.channel as string | undefined) ?? '?';
      const chat = (s.chat as string | undefined) ?? '?';
      const thread = s.thread ? ` · thread ${s.thread}` : '';
      const mention = s.mention_only ? ' · @mention only' : '';
      return `${ch}: ${chat}${thread}${mention}`;
    }
    return '';
  }

  function kindIcon(kind: TriggerKind): IconName {
    if (kind === 'schedule') return 'clock';
    if (kind === 'webhook') return 'zap';
    if (kind === 'chat') return 'comment';
    return 'bell';
  }
</script>

<div class="tp">
  <div class="tp-head">
    <span class="tp-title">Triggers</span>
    <button class="btn ghost small" onclick={() => edit()}>
      <Icon name="plus" size={12} /> Add
    </button>
  </div>

  {#if adding}
    <div class="add-form">
      <label class="fl">
        <span>Kind</span>
        <select
          bind:value={form.kind}
          disabled={editingId !== null}
          title={editingId !== null ? 'Kind can’t be changed. Delete this trigger and add a new one.' : 'Trigger kind'}
        >
          <option value="schedule">Schedule</option>
          <option value="webhook">Webhook</option>
          <option value="event">Event</option>
          <option value="chat">Chat binding</option>
        </select>
      </label>

      {#if form.kind === 'schedule'}
        <label class="fl">
          <span>Cadence</span>
          <select bind:value={form.cadence}>
            <option value="interval">Interval</option>
            <option value="daily">Daily</option>
            <option value="weekly">Weekly</option>
            <option value="cron">Cron</option>
          </select>
        </label>
        {#if form.cadence === 'interval'}
          <label class="fl">
            <span>Every (minutes, min 5)</span>
            <input type="number" min="5" max="10080" bind:value={form.everyMin} />
          </label>
        {:else if form.cadence === 'cron'}
          <label class="fl"><span>Cron (5 fields)</span><input dir="ltr" bind:value={form.cron} placeholder="0 9 * * 1-5" /></label>
          <div class="preset-row" role="group" aria-label="Cron presets">
            {#each CRON_PRESETS as p (p.expr)}
              <button type="button" class="preset-chip" class:on={form.cron.trim() === p.expr} aria-pressed={form.cron.trim() === p.expr} onclick={() => (form.cron = p.expr)}>{p.label}</button>
            {/each}
          </div>
          {#if cronHuman(form.cron)}<p class="hint">{cronHuman(form.cron)}</p>{/if}
        {:else}
          <label class="fl">
            <span>At (HH:MM, in the timezone below)</span>
            <input dir="ltr" type="text" placeholder="09:00" bind:value={form.atTime} />
          </label>
          {#if form.cadence === 'weekly'}
            <label class="fl">
              <span>Weekday</span>
              <select bind:value={form.weekday}>
                {#each ['Mon','Tue','Wed','Thu','Fri','Sat','Sun'] as d, i (i)}
                  <option value={i}>{d}</option>
                {/each}
              </select>
            </label>
          {/if}
        {/if}
        <label class="fl"><span>Timezone (IANA)</span><input dir="auto" bind:value={form.timezone} placeholder="Asia/Jerusalem" /></label>
        <label class="fl"><span>Run prompt</span><textarea dir="auto" bind:value={form.prompt} rows="3"></textarea></label>
      {:else if form.kind === 'event'}
        <label class="fl">
          <span>Event kind</span>
          <select bind:value={form.eventKind}>{#each EVENT_KINDS as [value, label] (value)}<option {value}>{label}</option>{/each}</select>
        </label>
        <label class="fl"><span>Match fields (JSON)</span><textarea dir="ltr" rows="3" bind:value={form.filter}></textarea></label>
        <p class="hint">All specified fields must match the event.</p>
      {:else if form.kind === 'chat'}
        <label class="fl">
          <span>Channel</span>
          <select bind:value={form.chatChannel}>
            <option value="slack">Slack</option>
            <option value="telegram">Telegram</option>
          </select>
        </label>
        <label class="fl">
          <span>Chat id</span>
          <input dir="auto" type="text" placeholder="C0123456 (Slack) / -100987654321 (Telegram)" bind:value={form.chatId} />
        </label>
        <label class="fl">
          <span>Thread (optional)</span>
          <input dir="auto" type="text" placeholder="thread ts — leave blank to match any thread" bind:value={form.chatThread} />
        </label>
        <label class="chk-row" class:disabled={form.chatChannel === 'telegram'}>
          <input
            type="checkbox"
            bind:checked={form.chatMentionOnly}
            disabled={form.chatChannel === 'telegram'}
          />
          <span>Only when the bot is @mentioned{form.chatChannel === 'telegram' ? ' (Slack only)' : ''}</span>
        </label>
        <p class="hint">Any message in this channel/chat starts the workflow — no keyword needed.</p>
        <label class="fl">
          <span>Updates in the chat thread</span>
          <select bind:value={form.chatUpdates} data-testid="trigger-chat-updates">
            <option value="">One live message, plus each step’s file</option>
            <option value="per_step">A message and a file per step, as before</option>
          </select>
        </label>
      {:else}
        <p class="hint">
          A unique token will be auto-generated. Call
          <code>POST /workflows/{workflowId}/webhook/&#123;token&#125;</code>
          from any external system to start a run.
        </p>
      {/if}

      <label class="fl"><span>Send results to</span><select bind:value={form.resultChannel}><option value="">No chat delivery</option><option value="slack">Slack</option><option value="telegram">Telegram</option></select></label>
      {#if form.resultChannel}
        <label class="fl"><span>Channel / chat ID</span><input dir="auto" bind:value={form.resultChat} /></label>
        <label class="fl"><span>Thread (optional)</span><input dir="auto" bind:value={form.resultThread} /></label>
      {/if}
      <label class="fl"><span>Result webhook (optional)</span><input dir="ltr" type="url" bind:value={form.resultWebhook} placeholder="https://example.com/result" /></label>
      <button class="btn small" disabled={previewing} onclick={previewTrigger}>{previewing ? 'Checking…' : 'Preview / validate'}</button>
      {#if preview}
        <div class="hint">{#if preview.length}Next fires ({previewTimezone.trim() || 'UTC'}):<ul>{#each preview as at, i (`${i}:${at}`)}<li>{formatPreviewTime(at, previewTimezone)}</li>{/each}</ul>{:else}Trigger configuration is valid.{/if}</div>
      {/if}
      <div class="add-btns">
        <button class="btn ghost small" onclick={() => (adding = false)}>Cancel</button>
        <button class="btn primary small" disabled={saving} onclick={addTrigger}>
          {saving ? 'Saving…' : editingId ? 'Save trigger' : 'Add trigger'}
        </button>
      </div>
    </div>
  {/if}

  <LoadState
    what="triggers"
    variant="compact"
    {loading}
    error={loadError}
    empty={triggers.length === 0}
    onretry={() => void load()}
  >
    {#snippet emptyView()}
      {#if !adding}<p class="empty">No triggers — the workflow only runs manually.</p>{/if}
    {/snippet}
  {#each triggers as t (t.id)}
    <div class="trig-row" class:disabled={!t.enabled}>
      <span class="trig-ic"><Icon name={kindIcon(t.kind)} size={13} /></span>
      <div class="trig-body">
        <span class="trig-kind">{KIND_LABEL[t.kind] ?? t.kind}</span>
        <span class="trig-spec" title={describeSpec(t)}>{describeSpec(t)}</span>
        {#if t.kind === 'chat'}<span class="trig-how">{chatBindingHow(t.spec)}</span>{/if}
        <TriggerStatus trigger={t} />
      </div>
      <Switch
        checked={t.enabled}
        onchange={() => toggle(t)}
        tone="success"
        label={`Enable ${KIND_LABEL[t.kind] ?? t.kind} trigger`}
        title={t.enabled ? 'On — click to pause this trigger' : 'Off — click to enable this trigger'}
      />
      {#if t.kind === 'webhook' && webhookUrl(t)}
        <button class="icon-btn" title="Copy the webhook URL (POST a JSON body to start a run)" aria-label="Copy webhook URL" onclick={() => copyWebhook(t)}><Icon name="copy" size={12} /></button>
        <button class="icon-btn" title="Copy webhook curl command" aria-label="Copy webhook curl" onclick={() => copyWebhookCurl(t)}><Icon name="terminal" size={12} /></button>
      {/if}
      <button class="icon-btn" title="Edit trigger" aria-label="Edit trigger" onclick={() => edit(t)}><Icon name="edit" size={12} /></button>
      <button class="row-del" title="Delete trigger…" aria-label="Delete trigger…" onclick={() => remove(t)}>
        <Icon name="trash" size={12} />
      </button>
    </div>
  {/each}
  </LoadState>
  <ScheduledByTasks {workflowId} />

  <!-- Trigger from chat: a copy-paste message that starts this workflow by name.
       Copy → paste into Slack/Telegram → pin it for one-click reuse. -->
  <div class="chat-trig">
    <div class="st-head">
      <span class="tp-title">Trigger from chat</span>
      <button class="btn ghost small" onclick={copyChat}>
        <Icon name={copied ? 'check' : 'copy'} size={12} /> {copied ? 'Copied' : 'Copy'}
      </button>
    </div>
    <p class="st-hint">
      Post this in a Slack/Telegram channel where the Otto bot is configured for
      this workspace, then <strong>pin it</strong> to reuse it. The bot matches the
      workflow by <strong>Name</strong> and starts a run (case, spacing and dash style
      don’t matter; an unknown name gets a “Did you mean” reply).
    </p>
    <pre class="st-snip">{chatSnippet}</pre>
    <p class="st-hint">
      Reply <code>help</code> in the thread for all commands;
      <code>status</code> / <code>skip</code> / <code>abort</code> control a running run.
    </p>
  </div>
</div>

<style>
  .chat-trig {
    margin-top: 8px;
    padding-top: 10px;
    border-top: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .st-head {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .st-head .tp-title {
    flex: 1;
  }
  .st-hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.5;
  }
  .st-snip {
    margin: 0;
    padding: 8px 10px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    line-height: 1.5;
    white-space: pre-wrap;
    color: var(--text);
    overflow-x: auto;
  }
  /* Inside the editor's Detail pane, right under its tab strip: no line of its own. */
  .tp {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 10px 12px;
  }
  .tp-head {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 4px;
  }
  .tp-title {
    font-size: var(--fs-s);
    font-weight: 600;
    color: var(--text-dim);
    flex: 1;
  }
  .add-form {
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 10px;
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .fl {
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .fl span {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-weight: 600;
  }
  .fl input,
  .fl select,
  .fl textarea {
    font: inherit;
    font-size: var(--fs-m);
    padding: 4px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .chk-row {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text);
    cursor: pointer;
  }
  .chk-row.disabled {
    color: var(--text-dim);
    cursor: default;
  }
  .chk-row input {
    margin: 0;
  }
  .add-btns {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
  }
  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    margin: 0;
  }
  .preset-row { display: flex; flex-wrap: wrap; gap: 4px; }
  .preset-chip {
    padding: 2px 8px;
    border: 1px solid var(--border);
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
    font: inherit;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .preset-chip:hover { color: var(--text); border-color: var(--border-strong); }
  .preset-chip.on { border-color: var(--accent-line); background: var(--accent-soft); color: var(--accent-text); }
  code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    background: var(--surface);
    padding: 1px 4px;
    border-radius: var(--radius-s);
  }
  .trig-row {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface);
  }
  .trig-row.disabled {
    opacity: var(--disabled-opacity);
  }
  .trig-ic {
    color: var(--text-dim);
    flex-shrink: 0;
  }
  .trig-body {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .trig-kind {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text);
    text-transform: capitalize;
  }
  .trig-spec {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .trig-how {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .row-del {
    background: none;
    border: none;
    cursor: pointer;
    color: var(--text-dim);
    padding: 4px;
    flex-shrink: 0;
  }
  .row-del:hover,
  .row-del:focus-visible {
    color: var(--danger);
  }
  .empty {
    font-size: var(--fs-s);
    color: var(--text-dim);
    margin: 4px 0;
  }
</style>
