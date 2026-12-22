<script lang="ts">
  import { latestOnly } from '../../lib/latest';
  import { safeJsonParse } from '../../lib/safeJson';
  import { onDestroy, tick, untrack } from 'svelte';
  import PathField from '../../lib/components/PathField.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import SearchSelect from '../../lib/pick/SearchSelect.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import BackgroundJobs from './BackgroundJobs.svelte';
  import Switch from '../../lib/components/Switch.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { confirmOutward, destWho } from '../../lib/confirmOutward';
  import { runAtLocal } from '../../lib/cadence';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { scheduledTasks } from '../../lib/stores/scheduledTasks.svelte';
  import { api } from '../../lib/api/client';
  import { scheduledTasksApi, type ScheduledTaskInput } from '../../lib/api/scheduledTasks';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { announce, announceShown } from '../../lib/announce.svelte';
  import type { EmailSenderResp, Integration, ScheduledTask, Workflow } from '../../lib/api/types';
  import { allProviders, defaultAgentProvider } from '../../lib/providers';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { harnessLabel } from '../../lib/providerRegistry';
  import { intervalProblem, pickerTime } from '../../lib/cadenceFields';
  import { taskDefinition, taskPatch, tzValid } from './taskEdits';
  import { previewSpeech } from './firePreview';
  import TaskCadenceFields from './TaskCadenceFields.svelte';
  import { takeStagedTaskDraft } from './actionDraft';

  interface Props {
    creating: boolean;
    editId: string | null;
    busy: boolean;
  }
  let { creating = $bindable(), editId = $bindable(), busy = $bindable() }: Props = $props();

  // Model catalog chunk: only the create/edit form asks for a model.
  const ModelPickerLazy = lazyComponent(() => import('../../lib/components/ModelPicker.svelte'));

  /** Daemon save failure. Field problems use `fieldError` / `intervalError`, not this banner. */
  let error = $state('');
  /** The control a submit rejected, with the message rendered under it. */
  let fieldError = $state<{ id: string; message: string } | null>(null);
  let intervalError = $state('');

  /** Form snapshot taken when the form opens — Back/Cancel only asks before
   *  discarding when something actually changed. */
  let formSnapshot = $state('');
  let formGeneration = 0;
  let alive = true;
  onDestroy(() => { alive = false; formGeneration++; });
  $effect(() => router.guard(() => canLeaveForm()));
  /** What the task delivered when the edit began ('' for a new task): a save
   *  re-confirms when delivery resumes or what/where/when it sends changes. */
  let originalDelivery = $state('');
  function deliveryKey(): string { return JSON.stringify({ ...taskInput(), name: undefined }); }

  // Workflows in this workspace, for the "Hand off to a workflow" picker.
  let wfOptions = $state.raw<Workflow[]>([]);
  let wfLoading = $state(false);
  let wfError = $state('');
  let wfLoaded = $state(false);
  let showAdvanced = $state(false);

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
  $effect(() => {
    if (creating || editId) untrack(() => void loadDestReady());
  });

  /** The browser's IANA timezone, e.g. "Europe/London" (default for new tasks). */
  const browserTz = (() => {
    try {
      return Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC';
    } catch {
      return 'UTC';
    }
  })();

  let fName = $state('');
  let fPrompt = $state('');
  let fSkill = $state('');
  let fKind = $state<'agent_prompt' | 'workflow'>('agent_prompt');
  let fProvider = $state(defaultAgentProvider());
  let fModel = $state(''); // '' = provider default
  let fWorkflowId = $state('');
  let fCadence = $state<'interval' | 'daily' | 'weekly' | 'cron' | 'once'>('interval');
  /** `once`: the local wall-clock fire time (`YYYY-MM-DDTHH:MM`, in the task's timezone). */
  let fRunAt = $state('');
  let fEveryMin = $state(60);
  let fAt = $state('03:00');
  let fWeekday = $state(0);
  let fCronExpr = $state('0 9 * * 1');
  let fTimezone = $state(browserTz);
  let fSandbox = $state<'none' | 'worktree'>('none');
  let fMaxRetries = $state(0);
  let fNotifyOnChange = $state(false);
  let fKeepJobs = $state(false);
  let fDestType = $state<'none' | 'slack' | 'telegram' | 'email' | 'webhook'>('none');
  let fChatId = $state('');
  let fEmailTo = $state('');
  let fUrl = $state('');
  let fEnabled = $state(true);
  let fCwd = $state('');

  let originalTask: { fields: ScheduledTaskInput; raw: ScheduledTask } | null = null;
  const tzOk = $derived(tzValid(fTimezone));
  /** Interval tasks hide the field, so a stale invalid zone there falls back. */
  const tzSent = $derived(fCadence === 'interval' && !tzOk ? browserTz : fTimezone.trim() || 'UTC');
  /** Standard 5-field cron (minute hour day-of-month month day-of-week). */
  const cronFieldCount = $derived(fCronExpr.trim() ? fCronExpr.trim().split(/\s+/).length : 0);

  const isPageActive = usePageActive();
  // Live registry (built-ins + custom); shell is valid for scheduled tasks.
  const PROVIDERS = $derived(allProviders());

  // Reset the picker on workspace changes.
  $effect(() => {
    void ws.currentId;
    wfSeq++;
    wfLoading = false;
    wfLoaded = false;
    wfOptions = [];
    wfError = '';
  });

  // Take a draft staged by Insights each time this kept-mounted page is shown.
  $effect(() => {
    if (!ws.currentId || !isPageActive()) return;
    untrack(() => {
      const draft = takeStagedTaskDraft();
      if (!draft) return;
      startCreate();
      fName = draft.title; fPrompt = draft.prompt;
    });
  });

  const presets = $derived(scheduledTasks.presets);

  function resetForm(): void {
    formGeneration++;
    originalTask = null;
    busy = false;
    fName = '';
    fPrompt = '';
    fSkill = '';
    fKind = 'agent_prompt';
    fProvider = defaultAgentProvider();
    fModel = '';
    fWorkflowId = '';
    fCadence = 'interval';
    fEveryMin = 60;
    fAt = '03:00';
    fWeekday = 0;
    fCronExpr = '0 9 * * 1';
    fRunAt = '';
    origRunAtRaw = origRunAtLocal = origRunAtTz = '';
    fTimezone = browserTz;
    fSandbox = 'none';
    fMaxRetries = 0;
    fNotifyOnChange = false;
    fKeepJobs = false;
    fDestType = 'none';
    fChatId = '';
    fEmailTo = '';
    fUrl = '';
    fEnabled = true;
    fCwd = '';
    error = '';
    fieldError = null;
    intervalError = '';
    // Fresh workflow list each time the form opens (one may have been added since).
    wfLoaded = false;
    wfError = '';
    showAdvanced = false;
  }

  function formState(): string {
    return JSON.stringify([fName, fPrompt, fSkill, fKind, fProvider, fModel, fWorkflowId, fCadence, fEveryMin, fAt, fWeekday,
      fCronExpr, fRunAt, fTimezone, fSandbox, fMaxRetries, fNotifyOnChange, fKeepJobs, fDestType, fChatId, fEmailTo, fUrl, fEnabled, fCwd]);
  }

  export function startCreate(): void {
    resetForm();
    creating = true;
    editId = null;
    originalDelivery = '';
    formSnapshot = formState();
  }

  /** Local Back/Cancel and route/workspace navigation share one decision. */
  async function canLeaveForm(): Promise<boolean> {
    if ((creating || editId) && formState() !== formSnapshot) {
      const ok = await confirmer.ask(editId ? 'Discard your changes to this task?' : 'Discard this new task?', {
        title: 'Discard changes',
        danger: true, confirmLabel: 'Discard',
      });
      if (!ok) return false;
    }
    formGeneration++;
    creating = false;
    editId = null;
    busy = false;
    error = '';
    fieldError = null;
    intervalError = '';
    return true;
  }

  export async function closeForm(): Promise<void> {
    await canLeaveForm();
  }

  let wfSeq = 0;
  let origRunAtRaw = '';
  let origRunAtLocal = '';
  let origRunAtTz = '';
  async function loadWorkflowOptions(): Promise<void> {
    const wsId = ws.currentId;
    if (!wsId) return;
    const seq = ++wfSeq;
    wfLoading = true;
    wfError = '';
    try {
      const list = await api.get<Workflow[]>(`/workspaces/${encodeURIComponent(wsId)}/workflows`);
      if (seq !== wfSeq || ws.currentId !== wsId) return;
      wfOptions = list;
      wfLoaded = true;
    } catch (e) {
      if (seq === wfSeq && ws.currentId === wsId) wfError = loadErrorText(e);
    } finally {
      if (seq === wfSeq) wfLoading = false;
    }
  }
  // Load the workflow picker the first time the form needs it.
  $effect(() => {
    if ((creating || editId) && fKind === 'workflow' && !wfLoaded && !wfLoading && !wfError) void loadWorkflowOptions();
  });

  function applyPreset(id: string): void {
    if (busy) return;
    resetForm(); // Blank, or a switch, never keeps the last preset's hidden settings
    const p = presets.find((x) => x.id === id);
    if (!p) return;
    fName = p.name;
    fPrompt = p.prompt;
    fSkill = p.skill ?? '';
    loadSchedule(p.schedule);
    // Review/security/dependency presets benefit from an isolated worktree + change-only notify.
    if (p.id.startsWith('weekly-')) {
      showAdvanced = true;
      fSandbox = 'worktree';
      fNotifyOnChange = p.id !== 'weekly-code-review';
    }
    const dt = (p.suggested_destination?.type as string) ?? 'none';
    fDestType = ['slack', 'telegram', 'email', 'webhook'].includes(dt) ? (dt as typeof fDestType) : 'none';
  }

  /** Populate the cadence form vars from a schedule object (preset or task). */
  function loadSchedule(s: Record<string, unknown>, tz?: string): void {
    const cad = (s.cadence as string) ?? 'interval';
    fCadence = ['daily', 'weekly', 'cron', 'once'].includes(cad) ? (cad as typeof fCadence) : 'interval';
    const rawRunAt = typeof s.run_at === 'string' ? s.run_at : '';
    const effectiveTz = tz ?? fTimezone;
    fRunAt = rawRunAt ? runAtLocal(rawRunAt, effectiveTz) : '';
    // UX #122: remember the untouched raw `run_at` so renaming a completed
    // one-shot task preserves its exact stored timestamp.
    origRunAtRaw = rawRunAt;
    origRunAtLocal = fRunAt;
    origRunAtTz = effectiveTz;
    fEveryMin = (s.every_min as number) ?? 60;
    fAt = pickerTime(s.at);
    fWeekday = (s.weekday as number) ?? 0;
    fCronExpr = (s.expr as string) ?? '0 9 * * 1';
  }

  export function startEdit(t: ScheduledTask): void {
    resetForm();
    editId = t.id;
    creating = false;
    fName = t.name;
    fPrompt = t.prompt;
    fSkill = t.skill ?? '';
    fKind = t.kind === 'workflow' ? 'workflow' : 'agent_prompt';
    fProvider = t.provider || defaultAgentProvider();
    fModel = t.model ?? '';
    fWorkflowId = t.workflow_id ?? '';
    fTimezone = t.timezone?.trim() || 'UTC';
    loadSchedule(t.schedule ?? {}, fTimezone);
    fSandbox = t.sandbox === 'worktree' ? 'worktree' : 'none';
    fMaxRetries = t.max_retries ?? 0;
    fNotifyOnChange = !!t.notify_on_change;
    fKeepJobs = !!t.keep_background_jobs;
    const d = t.destination ?? {};
    const dt = (d.type as string) ?? 'none';
    fDestType = ['slack', 'telegram', 'email', 'webhook'].includes(dt) ? (dt as typeof fDestType) : 'none';
    fChatId = (d.chat_id as string) ?? '';
    fEmailTo = (d.to as string) ?? '';
    fUrl = (d.url as string) ?? '';
    fEnabled = t.enabled;
    fCwd = t.cwd ?? '';
    originalDelivery = deliveryKey();
    originalTask = { fields: taskInput(), raw: t };
    showAdvanced = !!(fSkill || (fCwd && fProvider !== 'shell') || fSandbox !== 'none' || fMaxRetries || fNotifyOnChange);
    formSnapshot = formState();
  }

  function buildSchedule(): Record<string, unknown> {
    if (fCadence === 'interval') return { cadence: 'interval', every_min: Number(fEveryMin) };
    if (fCadence === 'daily') return { cadence: 'daily', at: fAt };
    if (fCadence === 'cron') return { cadence: 'cron', expr: fCronExpr.trim() };
    if (fCadence === 'once') {
      const runAt = origRunAtRaw && fRunAt === origRunAtLocal && fTimezone === origRunAtTz ? origRunAtRaw : fRunAt;
      return { cadence: 'once', run_at: runAt };
    }
    return { cadence: 'weekly', at: fAt, weekday: fWeekday };
  }

  function onIntervalInput(event: Event): void {
    const minutes = (event.currentTarget as HTMLInputElement).valueAsNumber;
    intervalError = intervalProblem(minutes);
  }

  // The form asks the daemon's own cadence evaluator (the one that stamps
  // `next_run_at`) for the next fires of the UNSAVED schedule, so `0 9 * * 0`
  // typed for Monday reads "Sun …" before Save — same idea as the workflow
  // trigger preview, but live (debounced) instead of behind a button.
  const previewSeq = latestOnly();
  let previewRetry = $state(0);
  const missingTime = $derived((fCadence === 'daily' || fCadence === 'weekly') && !/^([01]\d|2[0-3]):[0-5]\d$/.test(fAt));
  let firePreview = $state<{ key: string; times: string[]; tz: string; error: string } | null>(null);
  const previewKey = $derived.by(() => {
    if (!(creating || editId) || missingTime) return '';
    if (fCadence === 'interval') {
      if (intervalProblem(fEveryMin)) return '';
    } else if (!tzOk) return '';
    if (fCadence === 'cron' && cronFieldCount !== 5) return '';
    if (fCadence === 'once' && !fRunAt) return '';
    return JSON.stringify([buildSchedule(), tzSent]);
  });
  $effect(() => {
    void previewRetry;
    const key = previewKey;
    if (!key) {
      firePreview = null;
      return;
    }
    const parsed = safeJsonParse<[Record<string, unknown>, string] | null>(key, null);
    if (!Array.isArray(parsed) || parsed.length < 2) return;
    const [schedule, timezone] = parsed;
    const timer = setTimeout(() => {
      const t = previewSeq.begin(); // A→B→A: only the newest request may land
      scheduledTasksApi
        .preview(schedule, timezone)
        .then((r) => {
          if (t.current && alive && previewKey === key) firePreview = { key, times: r.next_fire_times, tz: timezone, error: '' };
        })
        .catch((e: unknown) => {
          if (t.current && alive && previewKey === key) {
            firePreview = { key, times: [], tz: timezone, error: e && typeof e === 'object' && 'status' in e && e.status === 404
              ? 'Check that your Otto daemon supports schedule previews.'
              : loadErrorText(e) };
          }
        });
    }, 350);
    return () => clearTimeout(timer);
  });
  /** Only a preview for the CURRENT form is shown (never a stale one). */
  const shownPreview = $derived(firePreview && firePreview.key === previewKey ? firePreview : null);
  $effect(() => { if (shownPreview && !shownPreview.error) announce(previewSpeech(shownPreview, fEnabled)); }); // the inserted line is silent

  function buildDestination(): Record<string, unknown> {
    switch (fDestType) {
      case 'slack':
      case 'telegram':
        return fChatId ? { type: fDestType, chat_id: fChatId } : { type: fDestType };
      case 'email':
        return { type: 'email', to: fEmailTo };
      case 'webhook':
        return { type: 'webhook', url: fUrl };
      default:
        return { type: 'none' };
    }
  }

  function onProviderSelect(v: string): void {
    fModel = ''; // the old provider's model means nothing to the new one
    if (v === 'custom') {
      if (PROVIDERS.includes(fProvider)) fProvider = '';
    } else {
      fProvider = v;
    }
  }

  function destWhere(): string {
    switch (fDestType) {
      case 'slack':
        return fChatId.trim() ? `the Slack channel ${fChatId.trim()}` : 'the Slack integration’s default channel';
      case 'telegram':
        return fChatId.trim() ? `the Telegram chat ${fChatId.trim()}` : 'the Telegram integration’s default chat';
      case 'email':
        return fEmailTo.trim() || 'an email address';
      case 'webhook':
        return fUrl.trim() || 'a webhook';
      default:
        return '';
    }
  }

  async function focusField(id: string): Promise<void> {
    await tick();
    const el = document.getElementById(id);
    if (!el) return;
    el.focus();
    el.scrollIntoView({ block: 'nearest' });
  }

  function failField(id: string, message: string): void {
    fieldError = { id, message };
    void focusField(id);
  }

  function taskInput(): ScheduledTaskInput {
    return {
      name: fName.trim(),
      kind: fKind,
      ...(fKind === 'workflow' ? { workflow_id: fWorkflowId.trim() || null } : {
        prompt: fPrompt, provider: fProvider.trim(), model: fModel.trim(),
        skill: fSkill.trim() || null, cwd: fCwd.trim(), sandbox: fSandbox,
        max_retries: fMaxRetries ?? 0, keep_background_jobs: fProvider === 'shell' && fKeepJobs,
      }),
      schedule: buildSchedule(),
      destination: buildDestination(),
      enabled: fEnabled,
      timezone: tzSent,
      notify_on_change: fNotifyOnChange,
    };
  }

  async function save(): Promise<void> {
    if (busy) return;
    error = '';
    fieldError = null;
    if (!ws.currentId) return;
    if (!fName.trim()) {
      failField('sched-name', 'Give the task a name.');
      return;
    }
    if (fKind === 'workflow' && !fWorkflowId.trim()) {
      failField('sched-workflow', 'Pick the workflow this task launches.');
      return;
    }
    if (fKind === 'agent_prompt' && !/^[a-zA-Z0-9_-]+$/.test(fProvider)) {
      return failField('sched-custom', 'Enter a provider slug using letters, numbers, hyphens or underscores.');
    }
    if (fKind === 'agent_prompt' && !fPrompt.trim()) {
      failField('sched-prompt', fProvider === 'shell' ? 'Enter the shell command to run.' : 'Enter the prompt for the agent.');
      return;
    }
    if (fKind === 'agent_prompt' && fSandbox === 'worktree' && !fCwd.trim() && fEnabled) {
      showAdvanced = true;
      return failField('sched-folder', 'Choose a repository folder to run in an isolated worktree.');
    }
    if (fDestType === 'email' && !fEmailTo.trim()) {
      failField('sched-email', 'Add the email address reports go to.');
      return;
    }
    if (fDestType === 'webhook' && !/^https?:\/\//i.test(fUrl.trim())) {
      failField('sched-webhook', 'Add the webhook URL (starting with http:// or https://).');
      return;
    }
    intervalError = fCadence === 'interval' ? intervalProblem(fEveryMin) : '';
    if (intervalError) {
      void focusField('sched-every');
      return;
    }
    if (missingTime) {
      void focusField('sched-at');
      return;
    }
    if (fCadence !== 'interval' && !tzOk) {
      void focusField('sched-tz');
      return;
    }
    if (fCadence === 'cron' && cronFieldCount !== 5) {
      void focusField('sched-cron');
      return;
    }
    if (fCadence === 'once' && !fRunAt) {
      failField('sched-run-at', 'Pick the date and time it runs.');
      return;
    }
    const body = taskInput();
    const base = originalTask;
    const wsId = ws.currentId;
    if (!wsId) return;
    const generation = formGeneration;
    const submittedId = editId;
    const submitted = formState();
    const delivery = deliveryKey();
    const outward = fDestType !== 'none' && fEnabled && delivery !== originalDelivery ? {
      verb: submittedId ? 'Save and deliver' : 'Create and deliver',
      title: 'Deliver reports outside Otto?',
      where: destWhere(),
      what: `The report of every run of “${body.name}” on its schedule, starting with the next run.`,
      who: destWho(fDestType),
    } : null;
    const ownsForm = () => alive && generation === formGeneration && ws.currentId === wsId;
    busy = true;
    try {
      if (outward && !await confirmOutward(outward)) return;
      if (!ownsForm()) return;
      const patch = base ? taskPatch(base.fields, body) : body;
      if (submittedId && base && Object.keys(patch).some(k => k !== 'name' && !(k === 'enabled' && !patch.enabled))) {
        const latest = await scheduledTasksApi.get(submittedId);
        if (!ownsForm()) return;
        if (taskDefinition(latest) !== taskDefinition(base.raw)) {
          error = 'This task changed elsewhere. Copy your edits and reopen the task to review its current settings.';
          return;
        }
      }
      const saved = submittedId ? await scheduledTasks.update(submittedId, patch) : await scheduledTasks.create(wsId, body);
      if (!ownsForm()) return;
      // Only adopt changes the form submitted. A rename response can carry
      // unseen provider/destination edits from another window.
      originalTask = { fields: body, raw: base ? { ...base.raw, ...patch } : saved };
      toasts.success(submittedId ? 'Scheduled task saved' : 'Scheduled task created', body.name);
      // Acknowledge exactly what was submitted. Keep edits made while saving,
      // and adopt a created id so the next save updates this same task.
      formSnapshot = submitted;
      originalDelivery = delivery;
      creating = false;
      editId = formState() === submitted ? null : submittedId ?? saved.id;
    } catch (e) {
      if (ownsForm()) {
        error = `Couldn’t save the task. ${loadErrorText(e)}`;
      }
    } finally {
      if (ownsForm()) busy = false;
    }
  }
</script>

{#snippet workingDir()}
  <label class="field">
    <span>{fSandbox === 'worktree' ? 'Repository folder' : 'Working dir (optional)'}</span>
    <PathField bind:value={fCwd}><input id="sched-folder" dir="ltr" class="input" aria-invalid={fieldError?.id === 'sched-folder'} bind:value={fCwd} placeholder={fProvider === 'shell' ? 'dir to run the command in' : 'repo path — not a sandbox'} /></PathField>
    {#if fieldError?.id === 'sched-folder'}<small class="field-hint bad" use:announceShown={{ text: fieldError.message, assertive: true }}>{fieldError.message}</small>{/if}
  </label>
{/snippet}
{#if creating || editId}
  <form class="form" onsubmit={(e) => { e.preventDefault(); void save(); }}>
    {#if error}<div class="err" use:announceShown={{ text: error, assertive: true }}><Icon name="warning" size={12} /> {error}</div>{/if}

    {#if !editId && presets.length}
      <label class="field">
        <span>Start from a preset</span>
        <select class="input" disabled={busy} onchange={(e) => applyPreset((e.currentTarget as HTMLSelectElement).value)}>
          <option value="">Blank task</option>
          {#each presets as p (p.id)}<option value={p.id}>{p.name}</option>{/each}
        </select>
      </label>
    {:else if !editId && scheduledTasks.presetsError}
      <LoadState what="presets" variant="compact" error={scheduledTasks.presetsError} empty onretry={() => void scheduledTasks.loadPresets()} />
    {/if}

    <label class="field">
      <span>Name</span>
      <input id="sched-name" dir="auto" class="input" bind:value={fName} placeholder="Nightly ticket review"
        aria-invalid={fieldError?.id === 'sched-name'}
        aria-describedby={fieldError?.id === 'sched-name' ? 'sched-name-err' : undefined} />
      {#if fieldError?.id === 'sched-name'}<small id="sched-name-err" class="field-hint bad" use:announceShown={{ text: fieldError.message, assertive: true }}>{fieldError.message}</small>{/if}
    </label>

    <div class="frow">
      <label class="field">
        <span>Type</span>
        <select class="input" bind:value={fKind} disabled={!!editId || busy} title={editId ? 'Task type is fixed when created' : undefined}>
          <option value="agent_prompt">Run an agent</option>
          <option value="workflow">Hand off to a workflow</option>
        </select>
        {#if editId}<small class="field-hint">Type is set at creation — create a new task to switch.</small>{/if}
      </label>
      {#if fKind === 'agent_prompt'}
        <label class="field">
          <span>Provider</span>
          <select
            class="input"
            value={PROVIDERS.includes(fProvider) ? fProvider : 'custom'}
            onchange={(e) => onProviderSelect((e.currentTarget as HTMLSelectElement).value)}
          >
            {#each PROVIDERS as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
            <option value="custom">Custom…</option>
          </select>
        </label>
      {:else}
        <label class="field">
          <span>Workflow</span>
          <SearchSelect id="sched-workflow" value={fWorkflowId} onchange={(id) => (fWorkflowId = id)} disabled={wfLoading} noun="workflows" missing={wfError ? 'couldn’t load workflows' : wfLoaded ? 'deleted or in another workspace' : 'loading workflows…'}
            invalid={fieldError?.id === 'sched-workflow'} describedby={fieldError?.id === 'sched-workflow' ? 'sched-workflow-err' : undefined}
            empty={wfError ? 'Couldn’t load workflows' : !wfLoaded ? 'Loading workflows…' : wfOptions.length ? 'Choose a workflow…' : 'No workflows in this workspace'}
            options={wfOptions.map((w) => ({ value: w.id, label: w.name || 'Untitled workflow' }))} />
          {#if fieldError?.id === 'sched-workflow'}<small id="sched-workflow-err" class="field-hint bad" use:announceShown={{ text: fieldError.message, assertive: true }}>{fieldError.message}</small>{/if}
          {#if wfError}<LoadState what="workflows" variant="compact" error={wfError} empty onretry={() => void loadWorkflowOptions()} />{/if}
        </label>
      {/if}
    </div>

    {#if fKind === 'agent_prompt' && !PROVIDERS.includes(fProvider)}
      <label class="field">
        <span>Custom provider slug</span>
        <input id="sched-custom" dir="ltr" class="input" aria-invalid={fieldError?.id === 'sched-custom'} bind:value={fProvider} placeholder="my-custom-agent (register it in Settings first)" />
        {#if fieldError?.id === 'sched-custom'}<small class="field-hint bad" use:announceShown={{ text: fieldError.message, assertive: true }}>{fieldError.message}</small>{/if}
      </label>
    {/if}

    {#if fKind === 'agent_prompt'}
      <!-- Hides itself when the provider has no model-flag template (e.g. shell). -->
      {#if ModelPickerLazy.error}
        <LoadState what="models" error={ModelPickerLazy.error} onretry={() => ModelPickerLazy.retry()} />
      {:else if ModelPickerLazy.component}
        <ModelPickerLazy.component provider={fProvider} value={fModel} onchange={(m) => (fModel = m)} />
      {:else}
        <LoadState what="models" loading />
      {/if}
    {/if}

    {#if fKind === 'workflow'}
      <p class="hint">The task launches this workflow on its cadence and reports the run outcome — or add a Schedule trigger on the workflow itself.</p>
    {:else}
      <label class="field">
        <span>{fProvider === 'shell' ? 'Shell command' : 'Prompt (the agent’s instructions)'}</span>
        <textarea id="sched-prompt" dir={fProvider === 'shell' ? 'ltr' : 'auto'} class={fProvider === 'shell' ? 'grow input mono' : 'grow input'} bind:value={fPrompt} style:--min-rows={fProvider === 'shell' ? 4 : 6} placeholder={fProvider === 'shell' ? 'e.g. df -h && uptime' : 'Go over every ticket updated in the last 24h…'} oninput={() => { if (fieldError?.id === 'sched-prompt' && fPrompt.trim()) fieldError = null; }} aria-invalid={fieldError?.id === 'sched-prompt'} aria-describedby={fieldError?.id === 'sched-prompt' ? 'sched-prompt-err' : undefined}></textarea>
        {#if fieldError?.id === 'sched-prompt'}<small id="sched-prompt-err" class="field-hint bad" use:announceShown={{ text: fieldError.message, assertive: true }}>{fieldError.message}</small>{/if}
      </label>
    {/if}

    <TaskCadenceFields
      bind:fCadence bind:fEveryMin bind:fRunAt bind:fCronExpr bind:fAt bind:fWeekday bind:fTimezone
      {intervalError} {fieldError} {cronFieldCount} {tzOk} {onIntervalInput} {shownPreview} {missingTime} enabled={fEnabled}
      onretry={() => { firePreview = null; previewRetry++; }}
    />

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

    {#if fProvider === 'shell' && fKind === 'agent_prompt'}
      {@render workingDir()}
      <BackgroundJobs bind:checked={fKeepJobs} />
    {/if}

    <div class="task-switch">
      <Switch checked={fEnabled} label="Run on this schedule" onchange={(enabled) => (fEnabled = enabled)} />
      <span>{fEnabled ? 'Run on this schedule' : 'Paused'}</span>
    </div>
    {#if !fEnabled}
      <p class="hint">Automatic runs and report delivery wait until you enable this task.</p>
    {/if}

    <div class="adv">
      <button type="button" class="adv-toggle" aria-expanded={showAdvanced} aria-controls="sched-advanced" onclick={() => (showAdvanced = !showAdvanced)}>
        <Icon name={showAdvanced ? 'chevronDown' : 'chevronRight'} size={12} /> Advanced
        <span class="adv-hint">{fKind === 'agent_prompt' && fProvider !== 'shell' ? 'skill, working dir, sandbox, retries, delivery rules' : fKind === 'workflow' ? 'delivery rules' : 'sandbox, retries, delivery rules'}</span>
      </button>
    {#if showAdvanced}
    <div class="adv-body" id="sched-advanced">
    {#if fKind === 'agent_prompt' && fProvider !== 'shell'}
      <div class="frow">
        <label class="field">
          <span>Skill (optional, inlined)</span>
          <input dir="auto" class="input" bind:value={fSkill} placeholder="e.g. db-mysql" />
        </label>
        {@render workingDir()}
      </div>
    {/if}
    {#if fKind === 'agent_prompt'}
      <div class="frow">
        <label class="field">
          <span>Sandbox</span>
          <select class="input" bind:value={fSandbox}>
            <option value="none">Run in working dir</option>
            <option value="worktree">Isolated git worktree</option>
          </select>
        </label>
        <label class="field">
          <span>Retries on failure (0–5)</span>
          <input class="input" type="number" min="0" max="5" bind:value={fMaxRetries} />
        </label>
      </div>
    {/if}

    <div class="task-switch">
      <Switch checked={fNotifyOnChange} label="Only deliver when the report meaningfully changes" onchange={(enabled) => (fNotifyOnChange = enabled)} />
      <span>Only deliver when the report meaningfully changes</span>
    </div>
    </div>
    {/if}
    </div>

    <div class="actions">
      <button type="button" class="btn" disabled={busy} onclick={closeForm}>Cancel</button>
      <button type="submit" class="btn primary" disabled={busy || !ws.currentId}>
        {busy ? 'Saving…' : editId ? 'Save changes' : fEnabled ? 'Create task' : 'Create paused task'}
      </button>
    </div>
  </form>
{/if}

<style>
  .err { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; background: var(--danger-soft); color: var(--text); padding: 8px 12px; border-radius: var(--radius-s); margin-block-end: 12px; font-size: var(--fs-s); }
  .err :global(svg) { color: var(--danger); flex-shrink: 0; }
  .form { display: flex; flex-direction: column; gap: 12px; max-inline-size: 720px; }
  .frow { display: flex; gap: 12px; flex-wrap: wrap; }
  /* Shared .field (app.css); the form's gap spaces the rows, so no bottom margin. */
  .frow .field { flex: 1; min-inline-size: 180px; }
  .field { margin-block-end: 0; font-size: var(--fs-s); color: var(--text); min-inline-size: 0; }
  .field > span, .field > label { color: var(--text-dim); font-weight: 500; }
  .field :global(.input) { inline-size: 100%; }
  .field :global(.mono) { font-family: var(--font-mono); }
  .field .field-hint { color: var(--text-dim); font-size: var(--fs-xs); display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .field .field-hint.bad { color: var(--danger); }
  .task-switch { display: flex; align-items: center; gap: var(--sp-4); font-size: var(--fs-s); }
  .adv { border-block-start: 1px solid var(--border); padding-block-start: 10px; }
  .adv-toggle {
    display: flex; align-items: center; gap: 6px; inline-size: 100%;
    background: none; border: none; padding: 2px 0; font: inherit; font-size: var(--fs-m); font-weight: 600;
    color: var(--text); cursor: pointer; text-align: start;
  }
  .adv-hint { flex: 1; min-inline-size: 0; font-weight: 400; font-size: var(--fs-s); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .adv-body { display: flex; flex-direction: column; gap: 12px; margin-block-start: 12px; }
  .hint { font-size: var(--fs-s); color: var(--text-dim); margin: 0 0 4px; }
  .actions { display: flex; gap: 8px; justify-content: flex-end; margin-block-start: 8px; padding-block-start: 12px; border-block-start: 1px solid var(--border); }
</style>
