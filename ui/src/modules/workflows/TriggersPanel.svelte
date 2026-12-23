<script lang="ts">
  import { onDestroy, untrack } from 'svelte'; import { formatDateTime } from '../../lib/intlCache'; import TimezoneList from '../../lib/pick/TimezoneList.svelte';
  import { toastError } from '../../lib/toastError';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Switch from '../../lib/components/Switch.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { api, ApiError, baseUrl } from '../../lib/api/client';
  import { liveQuery, type LiveEvent } from '../../lib/live'; import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { syncPollerWithPageActive, usePageActive } from '../../lib/pageActive.svelte';
  const isPageActive = usePageActive();
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import { confirmOutward, destWho } from '../../lib/confirmOutward';
  import type { WorkflowTrigger } from '../../lib/api/types';
  import {
    buildTriggerSpec,
    chatBindingHow,
    clearTriggerDraft,
    defaultTriggerForm,
    EVENT_FIELDS,
    EVENT_KINDS,
    formFromTrigger,
    getTriggerDraft,
    pendingTriggerSave,
    saveTriggerOnce,
    setTriggerDraft,
    triggerFormSignature,
    validateTriggerForm,
    type TriggerFieldErrors,
  } from './triggerForm';
  import {
    CRON_PRESETS,
    describeTriggerSpec,
    isLoopbackBase,
    mapTriggerServerError,
    TRIGGER_KIND_LABEL,
    triggerKindIcon,
    webhookUrlFor,
  } from './triggerHelpers';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import { cronHuman } from '../../lib/cadence';
  import TriggerChatSnippet from './TriggerChatSnippet.svelte';
  import TriggerStatus from './TriggerStatus.svelte';
  import ScheduledByTasks from './ScheduledByTasks.svelte';

  interface Props {
    workflowId: string;
    workflowName?: string;
    triggers: WorkflowTrigger[];
    ontriggers?: (ts: WorkflowTrigger[]) => void;
    ondraftdirty?: (dirty: boolean) => void;
  }

  let { workflowId, workflowName = '', triggers = $bindable([]), ontriggers, ondraftdirty }: Props = $props();

  const uid = $props.id();
  const errId = (field: keyof TriggerFieldErrors) => (fieldErrors[field] ? `${uid}-${field}` : undefined);
  let alive = true;
  onDestroy(() => {
    alive = false;
  });

  function webhookUrl(t: WorkflowTrigger): string | null {
    return webhookUrlFor(baseUrl(), workflowId, t);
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

  const initialDraft = untrack(() => getTriggerDraft(workflowId));
  let adding = $state(initialDraft?.adding ?? false);
  let form = $state(initialDraft?.form ?? defaultTriggerForm());
  let editingId = $state<string | null>(initialDraft?.editingId ?? null);
  let originalRevision = initialDraft?.originalRevision;
  let originalSpec: Record<string, unknown> = initialDraft?.originalSpec ?? {};
  let baselineSig = $state(initialDraft?.baselineSig ?? '');
  let preview = $state<string[] | null>(null);
  let previewTimezone = $state('UTC');
  let previewing = $state(false);
  let previewTransportError = $state<string | null>(null);
  let serverFieldErrors = $state.raw<TriggerFieldErrors>({});
  let saveError = $state<string | null>(null);
  let saveTransportError = $state<string | null>(null);

  const localErrors = $derived(adding ? validateTriggerForm(form) : {});
  const fieldErrors = $derived<TriggerFieldErrors>({ ...localErrors, ...serverFieldErrors });
  const draftDirty = $derived(adding && triggerFormSignature(form) !== baselineSig);

  $effect(() => {
    setTriggerDraft(workflowId, adding ? { adding, editingId, originalRevision, originalSpec, form: $state.snapshot(form), baselineSig } : null);
    ondraftdirty?.(draftDirty);
  });

  function clearServerErrors(): void {
    serverFieldErrors = {};
    saveError = null;
    saveTransportError = null;
    previewTransportError = null;
  }

  function mapServerValidationError(msg: string): TriggerFieldErrors {
    return mapTriggerServerError(msg);
  }

  async function edit(t?: WorkflowTrigger): Promise<void> {
    if (saving) return;
    if (draftDirty && !(await confirmer.ask('Discard the unsaved changes to this trigger?', { title: 'Discard changes', danger: true, confirmLabel: 'Discard' }))) return;
    editingId = t?.id ?? null;
    originalRevision = t?.revision;
    originalSpec = t ? { ...(t.spec as Record<string, unknown>) } : {};
    const nextForm = t ? formFromTrigger(t) : defaultTriggerForm();
    form = nextForm;
    baselineSig = triggerFormSignature(nextForm);
    preview = null;
    clearServerErrors();
    adding = true;
  }
  function cancelForm(): void {
    if (saving) return;
    adding = false;
    clearServerErrors();
    clearTriggerDraft(workflowId);
    ondraftdirty?.(false);
  }
  let previewAc: AbortController | null = null;
  let previewSeq = 0;

  async function previewTrigger(): Promise<void> {
    clearServerErrors();
    if (Object.keys(localErrors).length > 0) return;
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
      previewTransportError = null;
    } catch (e) {
      if (!alive || ac.signal.aborted || seq !== previewSeq) return;
      const msg = loadErrorText(e);
      if (e instanceof ApiError && (e.status === 400 || e.status === 422)) {
        const mapped = mapServerValidationError(msg);
        serverFieldErrors = mapped;
        if (!Object.keys(mapped).length) saveError = msg;
      } else {
        previewTransportError = msg;
      }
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
      runAt: form.runAt,
      timezone: form.timezone,
    });
    void sig;
    previewAc?.abort();
    previewAc = null;
    preview = null;
    previewing = false;
    serverFieldErrors = {};
    previewTransportError = null;
    if (!adding || form.kind !== 'schedule') return;
    if (Object.keys(localErrors).length > 0) return;
    const timezone = form.timezone;
    let spec: Record<string, unknown>;
    try {
      // Untracked: the spec also reads the prompt/result fields, which must not
      // re-fire (and blank) the preview on every keystroke; `sig` lists what does.
      spec = untrack(buildSpec);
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
          previewTransportError = null;
        })
        .catch((e) => {
          if (ac.signal.aborted || !alive || seq !== previewSeq) return;
          const msg = loadErrorText(e);
          if (e instanceof ApiError && (e.status === 400 || e.status === 422)) {
            serverFieldErrors = mapServerValidationError(msg);
          } else {
            previewTransportError = msg;
          }
        })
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

  const pending = untrack(() => pendingTriggerSave(workflowId));
  let saving = $state(!!pending);
  if (pending) void receiveTrigger(pending).finally(() => { saving = false; });

  let loading = $state(true);
  let loadError = $state<string | null>(null);
  // A refresh begun before a mutation cannot replace the committed list.
  let mutationSeq = 0;
  let loadSeq = 0;
  async function load(): Promise<void> {
    const before = mutationSeq, seq = ++loadSeq;
    loading = true;
    try {
      const ts = await api.get<WorkflowTrigger[]>(`/workflows/${encodeURIComponent(workflowId)}/triggers`);
      if (!alive || before !== mutationSeq || seq !== loadSeq) return;
      triggers = ts;
      loadError = null;
      ontriggers?.(ts);
    } catch (e) {
      if (alive && before === mutationSeq && seq === loadSeq) loadError = loadErrorText(e);
    } finally {
      if (alive && seq === loadSeq) loading = false;
    }
  }

  const KIND_LABEL = TRIGGER_KIND_LABEL; useResourceSync({ kinds: ['workflow_trigger'], ignoreOwn: true, refetch: () => (workflowId && !loading ? load() : undefined) }); // added/edited/removed elsewhere

  $effect(() => {
    if (workflowId) void load();
  });

  // A trigger firing starts a run: refresh "Last fired" on run starts instead
  // of only when the panel is reopened (events carry no workflow id, so any
  // run of the workspace counts; rate-capped). A start is a queued run or a
  // run's first steps — not every later node update of every run.
  $effect(() => {
    const id = workflowId;
    const wid = ws.currentId;
    if (!id) return;
    const poller = liveQuery({
      on: ['workflow_run_updated'],
      match: (ev: LiveEvent) =>
        ev.workspace_id === wid && (ev.status === 'pending' || (ev.status === 'running' && ev.nodes_done === 0 && Number(ev.nodes_total) > 0)),
      fallbackMs: 60_000,
      minIntervalMs: 5_000,
      immediate: false,
      run: async (signal) => {
        if (loading) return;
        const before = mutationSeq, seq = loadSeq;
        const ts = await api.bg.get<WorkflowTrigger[]>(`/workflows/${encodeURIComponent(id)}/triggers`, signal);
        if (signal.aborted || !alive || before !== mutationSeq || seq !== loadSeq) return;
        triggers = ts;
        ontriggers?.(ts);
      },
    });
    const stopPauseSync = syncPollerWithPageActive(poller, isPageActive);
    return () => { stopPauseSync(); poller.stop(); };
  });

  function buildSpec(): Record<string, unknown> { return buildTriggerSpec(form, originalSpec); }

  function formatPreviewTime(iso: string, tz: string): string {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    const zone = tz.trim() || 'UTC';
    // Asking for a zone alone would print the date without its time.
    const parts = { weekday: 'short', month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' } as const;
    try { return formatDateTime(d, { ...parts, timeZone: zone }); } catch { return formatDateTime(d, parts); }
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
    saving = true;
    try { await submitTrigger(); } finally { saving = false; }
  }
  async function submitTrigger(): Promise<void> {
    clearServerErrors();
    if (Object.keys(localErrors).length > 0) return;
    let spec: Record<string, unknown>;
    try {
      spec = buildSpec();
    } catch (e) {
      const msg = loadErrorText(e);
      serverFieldErrors = mapServerValidationError(msg);
      if (!Object.keys(serverFieldErrors).length) saveError = msg;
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
    // A binding lets a chat start runs here and posts into it: say so once.
    const bindKey = (s: Record<string, unknown>) => JSON.stringify([s.channel, s.chat, s.thread, s.mention_only]);
    if (form.kind === 'chat' && (!editingId || bindKey(spec) !== bindKey(originalSpec))) {
      const net = form.chatChannel === 'slack' ? 'Slack channel' : 'Telegram chat';
      const ok = await confirmOutward({
        verb: editingId ? 'Save binding' : 'Add binding',
        title: 'Let a chat start this workflow?',
        where: `${net} ${String(spec.chat)}${spec.thread ? ` (thread ${String(spec.thread)})` : ''}`,
        what: `${chatBindingHow(spec)} Each run of “${workflowName || 'this workflow'}” runs agents on this Mac and posts its progress and each step’s file in the thread.`,
        who: `Everyone in that ${net.split(' ')[1]} can start runs and sees what is posted.`,
      });
      if (!ok || !alive) return;
    }
    await receiveTrigger(saveTriggerOnce(workflowId, () => editingId
      ? api.patch<WorkflowTrigger>(`/workflow-triggers/${encodeURIComponent(editingId)}`, { spec, expected_revision: originalRevision })
      : api.post<WorkflowTrigger>(`/workflows/${encodeURIComponent(workflowId)}/triggers`, { kind: form.kind, spec, enabled: true })));
  }

  async function receiveTrigger(request: Promise<WorkflowTrigger>): Promise<void> {
    const markDirty = ondraftdirty;
    try {
      const t = await request;
      markDirty?.(false);
      if (!alive) return;
      mutationSeq++;
      triggers = editingId || triggers.some((x) => x.id === t.id) ? triggers.map((old) => old.id === t.id ? t : old) : [...triggers, t];
      ontriggers?.(triggers);
      adding = false;
      toasts.success(editingId ? 'Trigger updated' : 'Trigger added');
    } catch (e) {
      if (!alive) return;
      const msg = loadErrorText(e);
      if (e instanceof ApiError && e.status === 409) {
        saveError = 'This trigger changed. Copy your edits, then reopen the trigger to review its latest settings.';
        void load();
      } else if (e instanceof ApiError && (e.status === 400 || e.status === 422)) {
        const mapped = mapServerValidationError(msg);
        serverFieldErrors = mapped;
        if (!Object.keys(mapped).length) saveError = msg;
      } else {
        saveTransportError = msg;
      }
    }
  }

  async function toggle(t: WorkflowTrigger): Promise<void> {
    try {
      const updated = await api.patch<WorkflowTrigger>(`/workflow-triggers/${encodeURIComponent(t.id)}`, {
        enabled: !t.enabled, expected_revision: t.revision,
      });
      if (!alive) return;
      mutationSeq++;
      triggers = triggers.map((x) => (x.id === t.id ? updated : x));
      ontriggers?.(triggers);
    } catch (e) {
      if (alive && e instanceof ApiError && e.status === 409) void load();
      toastError('Couldn’t update the trigger', e);
    }
  }

  // Deleting a webhook also retires its token.
  async function remove(t: WorkflowTrigger): Promise<void> {
    const ok = await confirmer.ask(
      `Delete this ${(KIND_LABEL[t.kind] ?? t.kind).toLowerCase()} trigger (${describeSpec(t)})?${t.kind === 'webhook' ? ' Its webhook URL stops working.' : ''} To pause it instead, switch it off.`,
      { title: 'Delete trigger', danger: true, confirmLabel: 'Delete trigger' },
    );
    if (!ok) return;
    try {
      await api.del(`/workflow-triggers/${encodeURIComponent(t.id)}`);
      if (!alive) return;
      mutationSeq++;
      triggers = triggers.filter((x) => x.id !== t.id);
      ontriggers?.(triggers);
      toasts.success('Trigger deleted');
    } catch (e) {
      toastError('Couldn’t delete the trigger', e);
    }
  }

  const describeSpec = describeTriggerSpec;
  const kindIcon = triggerKindIcon;
</script>

<div class="tp">
  <div class="tp-head">
    <span class="tp-title">Triggers</span>
    <button class="btn ghost small" disabled={saving} onclick={() => edit()}>
      <Icon name="plus" size={12} /> Add
    </button>
  </div>

  {#if adding}
    <div class="add-form">
      <!-- Read-only while saving: an edit typed then would be lost when the save closes the form. -->
      <fieldset class="add-fs" disabled={saving}>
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
            <option value="once">Once</option>
          </select>
        </label>
        {#if form.cadence === 'interval'}
          <label class="fl">
            <span>Every (minutes, 5 to 525,600)</span>
            <input type="number" min="5" max="525600" aria-invalid={fieldErrors.everyMin ? 'true' : undefined} aria-describedby={errId('everyMin')} bind:value={form.everyMin} />
          </label>
          {#if fieldErrors.everyMin}<p class="field-err" id={errId('everyMin')}>{fieldErrors.everyMin}</p>{/if}
        {:else if form.cadence === 'once'}
          <label class="fl"><span>On (in the timezone below)</span><input type="datetime-local" aria-invalid={fieldErrors.runAt ? 'true' : undefined} aria-describedby={errId('runAt')} bind:value={form.runAt} /></label>
          {#if fieldErrors.runAt}<p class="field-err" id={errId('runAt')}>{fieldErrors.runAt}</p>{/if}
        {:else if form.cadence === 'cron'}
          <label class="fl"><span>Cron (5 fields)</span><input dir="ltr" aria-invalid={fieldErrors.cron ? 'true' : undefined} aria-describedby={errId('cron')} bind:value={form.cron} placeholder="0 9 * * 1-5" /></label>
          {#if fieldErrors.cron}<p class="field-err" id={errId('cron')}>{fieldErrors.cron}</p>{/if}
          <div class="preset-row" role="group" aria-label="Cron presets">
            {#each CRON_PRESETS as p (p.expr)}
              <button type="button" class="chip" aria-pressed={form.cron.trim() === p.expr} onclick={() => (form.cron = p.expr)}>{p.label}</button>
            {/each}
          </div>
          {#if !fieldErrors.cron && cronHuman(form.cron)}<p class="hint">{cronHuman(form.cron)}</p>{/if}
        {:else}
          <label class="fl">
            <span>At (HH:MM, in the timezone below)</span>
            <input dir="ltr" type="text" placeholder="09:00" aria-invalid={fieldErrors.atTime ? 'true' : undefined} aria-describedby={errId('atTime')} bind:value={form.atTime} />
          </label>
          {#if fieldErrors.atTime}<p class="field-err" id={errId('atTime')}>{fieldErrors.atTime}</p>{/if}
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
        <label class="fl"><span>Timezone (IANA)</span><input dir="auto" aria-invalid={fieldErrors.timezone ? 'true' : undefined} aria-describedby={errId('timezone')} bind:value={form.timezone} placeholder="Asia/Jerusalem" list="wf-tz-list" /></label><TimezoneList id="wf-tz-list" />
        {#if fieldErrors.timezone}<p class="field-err" id={errId('timezone')}>{fieldErrors.timezone}</p>{/if}
        <label class="fl"><span>Run prompt</span><textarea dir="auto" bind:value={form.prompt} class="grow" style:--min-rows={4}></textarea></label>
      {:else if form.kind === 'event'}
        <label class="fl">
          <span>Event kind</span>
          <select bind:value={form.eventKind}>{#each EVENT_KINDS as [value, label] (value)}<option {value}>{label}</option>{/each}</select>
        </label>
        <label class="fl"><span>Match fields (JSON)</span><textarea dir="ltr" class="grow" style:--min-rows={3} aria-invalid={fieldErrors.filter ? 'true' : undefined} aria-describedby={errId('filter')} bind:value={form.filter}></textarea></label>
        {#if fieldErrors.filter}<p class="field-err" id={errId('filter')}>{fieldErrors.filter}</p>{/if}
        <p class="hint">All specified fields must match the event. Fields: {(EVENT_FIELDS[form.eventKind] ?? []).join(', ')}.</p>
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
          <code>POST {baseUrl()}/api/v1/workflows/{workflowId}/webhook/&#123;token&#125;</code>
          to start a run.{isLoopbackBase(baseUrl()) ? ' This address works only on this Mac: GitHub, Jira and other external systems can’t reach it unless Otto’s network listener or Phone access is on.' : ''}
        </p>
      {/if}

      <label class="fl"><span>Send results to</span><select bind:value={form.resultChannel}><option value="">No chat delivery</option><option value="slack">Slack</option><option value="telegram">Telegram</option></select></label>
      {#if form.resultChannel}
        <label class="fl"><span>Channel / chat ID</span><input dir="auto" bind:value={form.resultChat} /></label>
        <label class="fl"><span>Thread (optional)</span><input dir="auto" bind:value={form.resultThread} /></label>
      {/if}
      <label class="fl"><span>Result webhook (optional)</span><input dir="ltr" type="url" bind:value={form.resultWebhook} placeholder="https://example.com/result" /></label>
      </fieldset>
      <button class="btn small" disabled={previewing || Object.keys(localErrors).length > 0} onclick={previewTrigger}>{previewing ? 'Checking…' : 'Preview / validate'}</button>
      {#if previewTransportError}
        <LoadState what="trigger preview" variant="compact" error={previewTransportError} empty onretry={() => void previewTrigger()} />
      {:else if preview}
        <div class="hint">{#if preview.length}Next fires ({previewTimezone.trim() || 'UTC'}):<ul>{#each preview as at, i (`${i}:${at}`)}<li>{formatPreviewTime(at, previewTimezone)}</li>{/each}</ul>{:else}Trigger configuration is valid.{/if}</div>
      {/if}
      {#if saveError}<p class="field-err" use:announceShown={{ text: saveError, assertive: true }}>{saveError}</p>{/if}
      {#if saveTransportError}
        <LoadState what="saving the trigger" variant="compact" error={saveTransportError} empty onretry={() => void addTrigger()} />
      {/if}
      <div class="add-btns">
        <button class="btn ghost small" disabled={saving} onclick={cancelForm}>Cancel</button>
        <button class="btn primary small" disabled={saving || loading || Object.keys(localErrors).length > 0} onclick={addTrigger}>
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
      <button class="icon-btn" title="Edit trigger" aria-label="Edit trigger" disabled={saving} onclick={() => edit(t)}><Icon name="edit" size={12} /></button>
      <button class="row-del" title="Delete trigger…" aria-label="Delete trigger…" disabled={saving} onclick={() => remove(t)}>
        <Icon name="trash" size={12} />
      </button>
    </div>
  {/each}
  </LoadState>
  <ScheduledByTasks {workflowId} />
  <TriggerChatSnippet {workflowName} />
</div>

<style>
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
  .add-fs { display: contents; }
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
    padding: 6px 8px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
  }
  .fl select { block-size: 30px; }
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
  .field-err {
    font-size: var(--fs-xs);
    color: var(--danger);
    margin: 0;
  }
  .preset-row { display: flex; flex-wrap: wrap; gap: 4px; }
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
