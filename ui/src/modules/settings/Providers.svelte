<script lang="ts">
  const PROV_TIME_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  const fmtProvTime = (ts: string): string => { const d = new Date(ts); return Number.isNaN(d.getTime()) ? ts : PROV_TIME_FMT.format(d); };
  import { onDestroy } from 'svelte'; import { getDateTimeFormat } from '../../lib/intlCache';
  import { serialLatest } from '../../lib/latest'; import { announceShown } from '../../lib/announce.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { NO_WORKSPACE } from '../../lib/labels';
  import { sectionLabel } from './sections';
  import { settingsSaveErrorText } from './ownerOnly';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Custom agent providers (root): add any CLI (kilo, aider, …) in `providers`;
  // non-root admins see Update all CLIs and the model catalog only.
  import { api } from '../../lib/api/client';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import type { Session } from '../../lib/api/types';
  import SectionIntro from './SectionIntro.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import CustomProviderModal from './CustomProviderModal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import SettingToggle from './SettingToggle.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { providerCatalog } from './providerCatalog.svelte';
  import { harnessLabel } from '../../lib/providers';
  import { plural } from '../../lib/plural';
  import { toastError } from '../../lib/toastError'; import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { formToProvider, joinArgs, providerToForm, type ProviderDef } from './providerForm';
  import { BUILTIN_PROVIDER_UPDATES } from '../../lib/providerRegistry';

  interface CliAutoUpdate {
    enabled: boolean;
    time_of_day: string; // "HH:MM"
    use_utc: boolean;
    reload_sessions: boolean;
  }

  const AUTO_UPDATE_DEFAULTS: CliAutoUpdate = { enabled: true, time_of_day: '03:00', use_utc: true, reload_sessions: true };

  // Built-in providers with their default update commands (the shared registry).
  const BUILTINS = BUILTIN_PROVIDER_UPDATES;

  let loading = $state(true);
  // A failed load shows inline with Retry. Rendering the form instead showed
  // the defaults as if they were saved — and every save here writes whole
  // objects (`providers`, `cli_auto_update`), so one click would have replaced
  // the real custom providers / update schedule with those defaults.
  let loadError = $state('');
  let saving = $state(false);
  let updating = $state(false);
  let custom: Record<string, ProviderDef> = $state.raw({});
  // PUT upserts exactly its payload. Send and acknowledge only the changed
  // keys, since concurrent replies can carry older snapshots of other fields.
  let allSettings: Record<string, unknown> = $state({});
  let defaultProvider = $state('');
  /** Model for the PR / commit DRAFT turns (`pr_draft_model`). Deliberately
   *  separate from the default provider model: drafting is a short, mechanical,
   *  user-blocking turn, so it defaults to the fastest model rather than
   *  inheriting a reasoning model and making the modal wait minutes. */
  let draftModel = $state('');
  const DRAFT_MODELS = ['haiku', 'sonnet', 'opus'];
  // Providers the user has EXCLUDED — hidden from every picker (they may have the
  // CLI installed but don't want to use it). Persisted as `disabled_providers`.
  // `shell` is never excludable (plain terminals need it).
  let disabled = $state<Set<string>>(new Set());

  // Daily CLI auto-update config (settings key `cli_auto_update`).
  let autoUpdate: CliAutoUpdate = $state({ ...AUTO_UPDATE_DEFAULTS });
  let lastRun: string | null = $state(null);
  let savingAuto = $state(false);

  // Skip permission prompts (settings key `agent_skip_permissions`, default ON).
  // On = built-in agents launch with their bypass flag (unattended); off = they
  // use their own ask/auto permission mode.
  let skipPermissions = $state(true);
  let savingSkip = $state(false);

  const catalogState = providerCatalog();
  const { loadCatalog, refreshModels } = catalogState;
  const { catalog, refreshingModels, catalogError, catalogLoading, refreshErrors } = $derived(catalogState);
  const selected = $derived(defaultProvider || 'claude');

  // Providers offered in the default-agent picker: the live registry from
  // /meta (built-ins + custom overrides), falling back to the built-in names.
  const providers = $derived(auth.meta?.providers ?? BUILTINS.map((b) => b.name));

  // form
  let editing: string | null = $state(null);
  let name = $state('');
  let cmd = $state('');
  let args = $state('');
  let resumeArgs = $state('');
  let updateCmd = $state('');
  let modelArgs = $state('');
  let modelFamily = $state('');
  let asAccount = $state(false);
  let formOpen = $state(false);
  // Inline validation for the provider sheet (not a toast — components.md §2).
  let formError = $state('');
  // Inline validation for the auto-update time field.
  let timeError = $state('');

  let settingsLoadSeq = 0, destroyed = false;
  onDestroy(() => { destroyed = true; ++settingsLoadSeq; });
  async function updateAllCLIs(): Promise<void> {
    const wsId = ws.currentId;
    if (!wsId) { toasts.error(NO_WORKSPACE); return; }
    if (updating) return;
    updating = true;
    try {
      const session = await api.post<Session>(`/workspaces/${encodeURIComponent(wsId)}/providers/update`, {});
      if (destroyed) return;
      ws.addSession(session); // navigates to the update session
      toasts.info('Updating CLIs…', 'Watch the Update CLIs session for progress');
    } catch (e) {
      if (!destroyed) toasts.error('Couldn’t update the provider', settingsSaveErrorText(e, loadErrorText));
    } finally {
      if (!destroyed) updating = false;
    }
  }

  $effect(() => {
    if (auth.isRoot) void loadSettings();
    else loading = false;
  });

  // Saved from another window or device, or by the nightly CLI update: re-read
  // quietly, the CLI versions and lists in /meta too. Under an open form or a
  // save here the settings wait until it ends.
  let missed = $state(false);
  function held(): boolean { return formOpen || saving || savingAuto || savingSkip; }
  async function follow(): Promise<void> {
    const meta = auth.followMeta();
    if (held()) missed = true;
    else if (auth.isRoot) await loadSettings(true);
    await meta;
  }
  useResourceSync({ kinds: ['settings'], refetch: follow });
  $effect(() => { if (missed && !held()) { missed = false; if (auth.isRoot) void loadSettings(true); } });

  async function loadSettings(background = false): Promise<void> {
    const quiet = background && !loading;
    const seq = ++settingsLoadSeq;
    if (!quiet) { loading = true; loadError = ''; }
    try {
      const next = await api.get<Record<string, unknown>>('/settings');
      if (destroyed || seq !== settingsLoadSeq) return;
      allSettings = next;
      custom = (allSettings['providers'] as Record<string, ProviderDef> | undefined) ?? {};
      defaultProvider = (allSettings['default_provider'] as string | undefined) ?? '';
      disabled = new Set((allSettings['disabled_providers'] as string[] | undefined) ?? []);
      autoUpdate = { ...AUTO_UPDATE_DEFAULTS, ...((allSettings['cli_auto_update'] as Partial<CliAutoUpdate> | undefined) ?? {}) };
      lastRun = (allSettings['cli_auto_update_last_run'] as string | undefined) ?? null;
      skipPermissions = (allSettings['agent_skip_permissions'] as boolean | undefined) ?? true;
      draftModel = (allSettings['pr_draft_model'] as string | undefined) ?? '';
      loadError = '';
    } catch (e) {
      if (!destroyed && !quiet && seq === settingsLoadSeq) loadError = loadErrorText(e);
    } finally {
      if (!destroyed && seq === settingsLoadSeq) loading = false;
    }
  }

  function openNew(): void {
    editing = null;
    name = cmd = args = resumeArgs = updateCmd = modelArgs = modelFamily = formError = '';
    asAccount = false;
    formOpen = true;
  }

  function openEdit(n: string): void {
    const p = custom[n];
    editing = n;
    name = n;
    const form = providerToForm(p);
    cmd = form.cmd;
    args = form.args;
    resumeArgs = form.resumeArgs;
    updateCmd = form.updateCmd;
    modelArgs = form.modelArgs;
    modelFamily = form.modelFamily ?? '';
    asAccount = !!form.asAccount;
    formError = '';
    formOpen = true;
  }

  function providerDraft() {
    return JSON.stringify([name, cmd, args, resumeArgs, updateCmd, modelArgs, modelFamily, typeof asAccount !== 'undefined' ? asAccount : false]);
  }

  async function persist(next: Record<string, ProviderDef>, submitted?: string): Promise<void> {
    if (saving) return;
    const draft = providerDraft();
    saving = true;
    try {
      const saved = await api.put<Record<string, unknown>>('/settings', {
        providers: next,
      });
      custom = (saved['providers'] as Record<string, ProviderDef>) ?? {};
      await auth.refreshMeta();
      void loadCatalog();
      toasts.success('Providers saved', 'Available immediately for new sessions');
      if (submitted && formOpen) {
        if (draft === providerDraft()) formOpen = false;
        else editing = submitted; // Continue editing the newly saved entry.
      }
    } catch (e) {
      toasts.error('Couldn’t save providers', settingsSaveErrorText(e, loadErrorText));
    } finally {
      saving = false;
    }
  }

  async function saveDraftModel(): Promise<void> {
    saving = true;
    try {
      const saved = await api.put<Record<string, unknown>>('/settings', {
        pr_draft_model: draftModel,
      });
      allSettings.pr_draft_model = saved.pr_draft_model;
      draftModel = (allSettings['pr_draft_model'] as string | undefined) ?? '';
      toasts.success(
        'Draft model saved',
        draftModel === ''
          ? 'PR and commit drafts use haiku (fastest)'
          : `PR and commit drafts use ${draftModel}`,
      );
    } catch (e) {
      draftModel = (allSettings['pr_draft_model'] as string | undefined) ?? '';
      toasts.error('Couldn’t save the draft model', settingsSaveErrorText(e, loadErrorText));
    } finally {
      saving = false;
    }
  }

  async function saveDefaultProvider(): Promise<void> {
    saving = true;
    try {
      const saved = await api.put<Record<string, unknown>>('/settings', {
        default_provider: defaultProvider,
      });
      allSettings.default_provider = saved.default_provider;
      defaultProvider = (allSettings['default_provider'] as string | undefined) ?? '';
      await auth.refreshMeta();
      toasts.success(
        'Default agent saved',
        defaultProvider === ''
          ? 'New sessions use the first available CLI'
          : `New sessions and channel replies default to ${defaultProvider}`,
      );
    } catch (e) {
      defaultProvider = (allSettings['default_provider'] as string | undefined) ?? '';
      toasts.error('Couldn’t save the default agent', settingsSaveErrorText(e, loadErrorText));
    } finally {
      saving = false;
    }
  }

  // Each PUT carries the whole list. Serialize writes and read the latest
  // optimistic state at send time, even when an earlier reply arrives first.
  const saveDisabled = serialLatest(() =>
    api.put<Record<string, unknown>>('/settings', { disabled_providers: [...disabled] }),
  );
  async function toggleProvider(nameOfProvider: string, enable: boolean): Promise<void> {
    const next = new Set(disabled);
    if (enable) next.delete(nameOfProvider);
    else next.add(nameOfProvider);
    disabled = next;
    try {
      const r = await saveDisabled();
      if (!r.ok) return; // a newer toggle's write carries this change
      allSettings.disabled_providers = r.value.disabled_providers;
      if (disabled === next) disabled = new Set((allSettings.disabled_providers as string[] | undefined) ?? []);
      await auth.refreshMeta();
      void loadCatalog();
      toasts.success(
        enable ? `${nameOfProvider} enabled` : `${nameOfProvider} hidden`,
        enable
          ? 'It reappears in every provider picker'
          : 'Hidden from every picker; existing sessions keep working',
      );
    } catch (e) {
      // A queued write carries all pending changes. If the last one fails,
      // restore the whole acknowledged list (including coalesced toggles).
      if (disabled !== next) return;
      disabled = new Set((allSettings.disabled_providers as string[] | undefined) ?? []);
      toasts.error(`Couldn’t ${enable ? 'enable' : 'hide'} ${nameOfProvider}`, settingsSaveErrorText(e, loadErrorText));
    }
  }

  // An incomplete time must never prevent turning off scheduled updates.
  async function saveAutoUpdate(): Promise<void> {
    const valid = /^(?:[01]?\d|2[0-3]):[0-5]\d$/;
    if (!autoUpdate.enabled && !valid.test(autoUpdate.time_of_day)) {
      const prior = (allSettings.cli_auto_update as CliAutoUpdate | undefined)?.time_of_day;
      autoUpdate.time_of_day = prior && valid.test(prior) ? prior : AUTO_UPDATE_DEFAULTS.time_of_day;
    }
    if (!valid.test(autoUpdate.time_of_day)) {
      timeError = 'Use HH:MM, for example 03:00.';
      return;
    }
    timeError = '';
    savingAuto = true;
    try {
      const saved = await api.put<Record<string, unknown>>('/settings', {
        cli_auto_update: { ...autoUpdate },
      });
      allSettings.cli_auto_update = saved.cli_auto_update;
      autoUpdate = { ...AUTO_UPDATE_DEFAULTS, ...((allSettings['cli_auto_update'] as Partial<CliAutoUpdate> | undefined) ?? {}) };
      toasts.success(
        autoUpdate.enabled ? 'Automatic updates on' : 'Automatic updates off',
        autoUpdate.enabled ? `Daily at ${autoUpdate.time_of_day} ${autoUpdate.use_utc ? 'UTC' : 'local time'}` : undefined,
      );
    } catch (e) {
      toasts.error('Couldn’t save automatic updates', settingsSaveErrorText(e, loadErrorText));
      // Re-read so the controls never show a schedule that isn't saved.
      autoUpdate = { ...AUTO_UPDATE_DEFAULTS, ...((allSettings['cli_auto_update'] as Partial<CliAutoUpdate> | undefined) ?? {}) };
    } finally {
      savingAuto = false;
    }
  }

  async function saveSkipPermissions(): Promise<void> {
    if (savingSkip) return;
    const target = skipPermissions;
    savingSkip = true;
    try {
      // Turning the bypass back ON removes a safety prompt from every new
      // session — ask first. Turning it off (safer) needs no confirmation.
      if (
        target &&
        !(await confirmer.ask(
          'New agent sessions will run tools, edit files and execute commands without asking you first.',
          { title: 'Skip permission prompts?', confirmLabel: 'Skip prompts', danger: true },
        ))
      ) {
        skipPermissions = false;
        return;
      }
      const saved = await api.put<Record<string, unknown>>('/settings', {
        agent_skip_permissions: target,
      });
      skipPermissions = (saved['agent_skip_permissions'] as boolean | undefined) ?? target;
      await auth.refreshMeta();
      toasts.success(
        skipPermissions ? 'Permission prompts skipped' : 'Permission prompts enabled',
        'Applies to new sessions; running sessions are unchanged.',
      );
    } catch (e) {
      skipPermissions = !target; // revert the optimistic toggle on failure
      toasts.error('Couldn’t save the permission setting', settingsSaveErrorText(e, loadErrorText));
    } finally {
      savingSkip = false;
    }
  }

  async function save(): Promise<void> {
    const n = name.trim();
    if (n === '' || cmd.trim() === '') {
      formError = 'Name and command are required.';
      return;
    }
    if (!/^[a-z0-9][a-z0-9_-]*$/.test(n)) {
      formError = 'Use lowercase letters, digits, - or _ in the name (for example kilo).';
      return;
    }
    if (editing !== n && custom[n]) {
      formError = `A custom provider named “${n}” already exists. Choose another name or edit it.`;
      return;
    }
    formError = '';
    const def = formToProvider(
      { cmd, args, resumeArgs, updateCmd, modelArgs, modelFamily, asAccount: typeof asAccount !== 'undefined' ? asAccount : false },
      editing ? custom[editing] : undefined,
    );

    const next = { ...custom };
    if (editing && editing !== n) delete next[editing];
    next[n] = def;
    await persist(next, n);
  }

  const removingProviders = new Set<string>();
  async function remove(n: string): Promise<void> {
    if (saving || destroyed || (typeof removingProviders !== 'undefined' && removingProviders.has(n))) return;
    const builtin = BUILTINS.some((b) => b.name === n);
    if (!(await confirmer.ask(builtin ? `Remove your override of “${n}”? It goes back to the built-in command; sessions already running on it keep working.` : `Remove the custom provider “${n}”? It disappears from every picker; sessions already running on it keep working. You’d have to re-enter its command to add it back.`, { title: 'Remove provider?', danger: true, confirmLabel: 'Remove' }))) return;
    if (saving || destroyed || (typeof removingProviders !== 'undefined' && removingProviders.has(n))) return;
    if (typeof removingProviders !== 'undefined') removingProviders.add(n);
    try { const next = { ...custom }; delete next[n]; await persist(next); }
    finally { if (typeof removingProviders !== 'undefined') removingProviders.delete(n); }
  }
</script>

{#snippet catalogHealth(provider: string)}
  {@const entry = catalog[provider]}
  {@const error = refreshErrors[provider] || entry?.last_error}
  {#if catalogLoading}
    <span class="hint">Reading model catalog…</span>
  {:else if catalogError}
    <LoadState what="the model catalog" variant="compact" loading={false} error={catalogError} empty onretry={loadCatalog} />
  {:else if entry || error}
    <div class="catalog-status" data-testid={`catalog-${provider}`}>
      <span>
        {harnessLabel(provider)} · {plural(entry?.models.length ?? 0, 'model')} · {entry?.fetched_at ? `Updated ${rel(entry.fetched_at)}` : 'Never refreshed'}
        {#if entry?.stale || error}<span class="field-err">{' · '}Stale{error ? ` · ${error}` : ''}</span>{/if}
      </span>
      <button type="button" class="btn small" disabled={refreshingModels !== null || catalogLoading} onclick={() => refreshModels(provider)}>
        {refreshingModels === provider ? 'Refreshing…' : entry?.stale || error ? 'Refresh this catalog' : 'Refresh models'}
      </button>
    </div>
  {:else}
    <span class="hint">No managed catalog for this provider.</span>
  {/if}
{/snippet}

<div class="settings-section">
  <PageHeader title={sectionLabel('providers')} subtitle="Agent CLIs Otto can spawn as sessions">
    {#snippet actions()}
      <!-- Not .primary: a maintenance command that opens a session, not this
           page's main job (and the header allows at most one primary). -->
      <button
        class="btn small"
        data-icon="download"
        onclick={updateAllCLIs}
        disabled={updating || loading}
        title="Run every CLI’s update command now, in a new session"
      >
        <Icon name="download" size={12} /> {updating ? 'Updating…' : 'Update all CLIs'}
      </button>
    {/snippet}
  </PageHeader>
  <PageBody width="readable">
  <SectionIntro>Choose an agent CLI for new sessions, or register one under Custom.</SectionIntro>
  <div class="providers-body">
  {#if !auth.isRoot}
    <p class="hint owner-note" role="note">
      The default agent, custom providers, automatic updates and permissions apply to the whole
      Otto daemon — only Otto’s owner can view or change them. You can still update the CLIs and
      refresh the model catalog.
    </p>
  {:else if loading || loadError}
    <LoadState what="provider settings" {loading} error={loadError || null} empty rows={4} onretry={() => void loadSettings()} />
  {:else}
    <SettingsGroup title="Default agent">
      <div class="field">
        <label for="prov-default">Agent for new sessions and channel replies</label>
        <select
          id="prov-default"
          class="input select"
          bind:value={defaultProvider}
          onchange={saveDefaultProvider}
          disabled={saving}
        >
          <option value="">Auto (Claude Code)</option>
          {#each providers as p (p)}
            <option value={p}>{harnessLabel(p)}</option>
          {/each}
          <!-- A saved default that's since been removed, renamed or hidden:
               without its own option the select showed “Auto” for it. -->
          {#if defaultProvider !== '' && !providers.includes(defaultProvider)}
            <option value={defaultProvider}>{harnessLabel(defaultProvider)} (unavailable)</option>
          {/if}
        </select>
        {@render catalogHealth(selected)}
      </div>
      <div class="field">
        <label for="prov-draft">PR &amp; commit draft model</label>
        <select id="prov-draft" class="input select" bind:value={draftModel} onchange={saveDraftModel} disabled={saving}>
          <option value="">Fastest (haiku)</option>
          {#each DRAFT_MODELS as m (m)}
            <option value={m}>{m}</option>
          {/each}
        </select>
        <span class="hint">
          Only for drafting a PR title/description or a commit message from a diff — a short job that blocks the
          dialog you’re looking at, so it doesn’t inherit the agent’s model and skips MCP servers and tools. Raise
          it if drafts come out thin. Needs the Claude Code CLI.
        </span>
      </div>
    </SettingsGroup>

    <SettingsGroup title="Automatic updates">
      <SettingToggle
        label="Update all CLIs automatically, every day"
        checked={autoUpdate.enabled}
        disabled={savingAuto}
        onchange={(v) => { autoUpdate.enabled = v; return saveAutoUpdate(); }}
      >
        Runs each CLI’s update command on a schedule. Default 03:00 UTC, when new versions are usually
        published; a missed window (Mac asleep or off) runs at the next opportunity.
        {#if lastRun}<span title={fmtProvTime(lastRun)}>Last run {rel(lastRun)}.</span>{/if}
      </SettingToggle>
      {#if autoUpdate.enabled}
        <div class="prow wrap">
          <label class="inline" for="prov-time">At</label>
          <input
            id="prov-time"
            class="input time"
            type="time"
            dir="ltr"
            bind:value={autoUpdate.time_of_day}
            onchange={saveAutoUpdate}
            disabled={savingAuto}
            aria-invalid={timeError ? 'true' : undefined}
            aria-describedby={timeError ? 'prov-time-err' : undefined}
          />
          <select class="input tz" bind:value={autoUpdate.use_utc} onchange={saveAutoUpdate} disabled={savingAuto} aria-label="Time zone">
            <option value={true}>UTC</option>
            <option value={false}>Local time</option>
          </select>
        </div>
        {#if timeError}<p class="field-err" id="prov-time-err" use:announceShown={{ text: timeError, assertive: true }}>{timeError}</p>{/if}
        <SettingToggle
          label="Reload open sessions onto the new version"
          hint="Reloaded sessions resume their conversation on the new binary."
          checked={autoUpdate.reload_sessions}
          disabled={savingAuto}
          onchange={(v) => { autoUpdate.reload_sessions = v; return saveAutoUpdate(); }}
        />
      {/if}
    </SettingsGroup>

    <SettingsGroup title="Permissions">
      <SettingToggle
        label="Skip permission prompts — run agents unattended"
        checked={skipPermissions}
        disabled={savingSkip}
        onchange={(v) => { skipPermissions = v; return saveSkipPermissions(); }}
      >
        On (default): built-in agents launch with their bypass flag
        (<code>--dangerously-skip-permissions</code>; codex
        <code>--dangerously-bypass-approvals-and-sandbox</code>) so tool use never blocks.
        Off: each CLI’s own permission mode (ask / auto) — tool use prompts in the session terminal.
        Applies to new sessions; running ones are unchanged. Background agent runs (workflow steps,
        scheduled tasks, swarms, self-improvement) still skip prompts — nobody is at their terminal to answer.
      </SettingToggle>
    </SettingsGroup>

    <!-- Enable/exclude toggle shared by built-in + custom rows. Excluding a
         provider hides it from every picker (it may be installed but unwanted);
         existing sessions on it keep working. `shell` is never excludable. -->
    {#snippet enableToggle(pname: string)}
      <SettingToggle
        label="Show in pickers"
        accessibleLabel={`Show in pickers: ${pname}`}
        title={disabled.has(pname) ? 'Show in provider pickers' : 'Hide from provider pickers'}
        checked={!disabled.has(pname)}
        onchange={(enabled) => toggleProvider(pname, enabled)}
      />
    {/snippet}

    <SettingsGroup title="Built-in">
      <!-- An overridden built-in is listed once, under Custom. -->
      {#each BUILTINS.filter((b) => !custom[b.name]) as b (b.name)}
        <div class="item" class:off={disabled.has(b.name)}>
          <span class="mono name">{b.name}</span>
          {#if b.updateCmd}
            <span class="dim sm mono meta" title="Update command">{b.updateCmd}</span>
          {/if}
          <span class="grow"></span>
          {#if b.name !== 'shell'}
            {@render enableToggle(b.name)}
          {:else}
            <span class="dim sm" title="Plain terminals need the shell provider">Always on</span>
          {/if}
        </div>
      {/each}
      {#snippet footer()}
        <p class="hint">
          Turn off a provider to hide it from pickers. Its running sessions continue.
        </p>
      {/snippet}
    </SettingsGroup>

    <SettingsGroup title="Custom">
      {#snippet actions()}
        <button class="btn small" data-icon="plus" disabled={saving} onclick={openNew}><Icon name="plus" size={12} /> Add provider…</button>
      {/snippet}
      {#each Object.entries(custom) as [n, p] (n)}
        <div class="item" class:off={disabled.has(n)}>
          <span class="mono name">{n}</span>
          <span class="dim sm mono meta" title={`${p.cmd} ${joinArgs(p.args)}`}>{p.cmd} {joinArgs(p.args)}</span>
          <span class="grow"></span>
          {#if BUILTINS.some((b) => b.name === n)}<Badge label="Overrides built-in" title="Replaces the built-in {n} provider" />{/if}
          {#if p.as_account && auth.meta?.provider_account_parents?.[n]}<Badge label={`Account · ${harnessLabel(auth.meta.provider_account_parents[n])}`} title={`Shown in ${harnessLabel(auth.meta.provider_account_parents[n])}’s account menu in Threads`} />{/if}
          {#if p.model_family}<Badge label={p.model_family} title={`CLI family: ${p.model_family}`} />{/if}
          {#if p.resume_args?.length}<Badge label="Resume" title="Resume arguments set" />{/if}
          {#if p.update_command}<Badge label="Update" title={`Update command: ${p.update_command}`} />{/if}
          {#if p.model_args?.length}<Badge label="Model" title={`Model flag: ${joinArgs(p.model_args)}`} />{/if}
          {@render enableToggle(n)}
          <button class="btn small ghost" disabled={saving} onclick={() => openEdit(n)}>Edit…</button>
          <button class="btn small danger" onclick={() => remove(n)} disabled={saving}>Remove…</button>
        </div>
      {:else}
        <div class="empty">No custom providers yet — Add provider… registers any other agent CLI.</div>
      {/each}
      {#snippet footer()}
        <p class="hint">
          <code>{'{sid}'}</code> and <code>{'{cwd}'}</code> expand in arguments; <code>{'{model}'}</code> in the
          model flag template.
        </p>
      {/snippet}
    </SettingsGroup>

  {/if}
    <SettingsGroup title="Models catalog">
      {#snippet actions()}
        <button
          class="btn small"
          data-icon="refresh"
          onclick={() => refreshModels()}
          disabled={refreshingModels !== null || catalogLoading}
        >
          <Icon name="refresh" size={12} /> {refreshingModels === '*' ? 'Refreshing…' : 'Refresh all'}
        </button>
      {/snippet}
      {#if catalogError && Object.keys(catalog).length}
        <LoadState what="the model catalog" variant="compact" loading={false} error={catalogError} empty onretry={loadCatalog} />
      {/if}
      {#each Object.entries(catalog).sort() as [prov, cat] (prov)}
        <div class="item">
          <span class="mono name">{prov}</span>
          <span class="dim sm">{plural(cat.models.length, 'model')}</span>
          {#if cat.stale || cat.last_error || refreshErrors[prov]}<Badge tone="warn" label="Stale" title={cat.last_error ?? 'The last refresh failed; showing the last good list'} />{/if}
          <span class="grow"></span>
          <span
            class="dim sm meta"
            title={cat.fetched_at ? `Fetched ${fmtProvTime(cat.fetched_at)}${cat.last_error ? ` · ${cat.last_error}` : ''}` : cat.last_error}
          >
            {cat.fetched_at ? `Fetched ${rel(cat.fetched_at)}` : 'Never fetched'}{#if refreshErrors[prov] || cat.last_error}&nbsp;· {refreshErrors[prov] || cat.last_error}{/if}
          </span>
          <button
            class="btn small ghost"
            onclick={() => refreshModels(prov)}
            disabled={refreshingModels !== null || catalogLoading}
            aria-label={`Refresh ${prov} models`}
          >
            {refreshingModels === prov ? 'Refreshing…' : 'Refresh'}
          </button>
        </div>
      {:else}
        {#if catalogError}
          <LoadState what="the model catalog" variant="compact" loading={catalogLoading} error={catalogError} empty={true} onretry={loadCatalog} />
        {:else}
          <div class="empty">No catalog yet — Refresh all to discover models.</div>
        {/if}
      {/each}
      {#snippet footer()}
        <p class="hint">
          Model ids discovered at runtime from each provider’s CLI or public docs (no API keys). Model pickers
          across Otto offer these; a failed refresh keeps the last good list and marks it Stale.
        </p>
      {/snippet}
    </SettingsGroup>
  </div>
  </PageBody>
</div>

{#if formOpen}
  <CustomProviderModal
    previous={editing ? custom[editing] : undefined}
    {editing}
    bind:name
    bind:cmd
    bind:args
    bind:resumeArgs
    bind:updateCmd
    bind:modelArgs
    bind:modelFamily
    bind:asAccount
    {formError}
    {saving}
    onclose={() => (formOpen = false)}
    onsave={() => void save()}
  />
{/if}

<style>
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .providers-body {
    display: flex;
    flex-direction: column;
    max-width: var(--settings-col);
  }
  .dim {
    color: var(--text-dim);
  }
  .sm {
    font-size: var(--fs-s);
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .providers-body .field {
    margin: 0;
  }
  .hint {
    margin: 0;
    max-width: 78ch;
    font-size: var(--fs-xs);
    line-height: 1.5;
    color: var(--text-dim);
  }
  .owner-note {
    margin-block-end: 16px;
  }
  .field-err {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .catalog-status {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    flex-wrap: wrap;
    font-size: var(--fs-s);
    color: var(--text-dim);
    overflow-wrap: anywhere;
  }
  .item {
    display: flex;
    align-items: center;
    gap: 10px;
    flex-wrap: wrap;
  }
  .item > :global(.st) {
    padding-block: 0;
  }
  .item .name {
    flex-shrink: 0;
    color: var(--text);
  }
  .item .meta {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  /* Excluded provider: dim the row (its name/command) so it reads as inactive,
     while leaving the toggle itself fully legible. */
  .item.off > .mono,
  .item.off > .dim {
    opacity: 0.55;
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  .empty {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .prow {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .prow.wrap {
    flex-wrap: wrap;
  }
  .inline {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .time {
    width: 110px;
  }
  .tz {
    min-width: 120px;
  }
  .select {
    max-width: 320px;
  }
  code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    background: var(--surface-2);
    padding: 1px 4px;
    border-radius: var(--radius-s);
  }
</style>
