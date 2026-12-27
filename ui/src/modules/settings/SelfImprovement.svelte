<script lang="ts">
  import { getDateTimeFormat } from '../../lib/intlCache';
  const SI_TIME_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  import { announce, announceShown, focusAppContent } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  import { NO_WORKSPACE } from '../../lib/labels';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte'; import { usePageActive } from '../../lib/pageActive.svelte'; const pageActive = usePageActive();
  import { latestOnly } from '../../lib/latest';
  import { toastError } from '../../lib/toastError';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { sectionLabel } from './sections';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import SectionIntro from './SectionIntro.svelte';
  import WorkspaceScope from './WorkspaceScope.svelte';
  import SettingToggle from './SettingToggle.svelte';
  import SavedElsewhere from '../../lib/components/SavedElsewhere.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Self-Improvement settings page: per-workspace scheduled self-reflection.
  // Periodically reviews recent sessions and improves the workspace's memory
  // and handling skills — safe edits apply automatically, risky ones queue for
  // approval here, with a recent-runs log.
  import { api } from '../../lib/api/client';
  import { improveApi } from '../../lib/api/improve';
  import type {
    Autonomy,
    ImprovementEdit,
    ImprovementRun,
    SelfImprovementConfig,
  } from '../../lib/api/types';
  import SelfImprovementBulk from './SelfImprovementBulk.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';
  import { improvementBus } from '../../lib/events.svelte';
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import DiffView from '../../lib/components/DiffView.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ApprovalActions from '../../lib/components/ApprovalActions.svelte';
  import AgentByline from '../../lib/components/AgentByline.svelte';
  import StatusBadge from '../../lib/components/StatusBadge.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import { runStatus, sentenceCase } from '../../lib/status';
  import { rel } from '../../lib/stores/now.svelte';

  // ---------------------------------------------------------------------------
  // State
  // ---------------------------------------------------------------------------

  let cfg: SelfImprovementConfig | null = $state(null);
  let allowlistText = $state('');
  let runs: ImprovementRun[] = $state.raw([]);
  let reviewsError = $state('');
  let runsError = $state('');
  let pending: ImprovementEdit[] = $state.raw([]);
  // The SAVED on/off state drives the calm “off” page, not the form toggle.
  let savedEnabled = $state(false);
  let loading = $state(false);
  let loadError = $state('');
  let saving = $state(false);
  // The editable fields as last loaded/saved, and the workspace they belong
  // to. The 30 s poll and every improvement event re-load this page; they
  // used to overwrite `cfg` too, snapping a half-edited form back with no
  // word. Now the form is only refreshed while it has no unsaved edits.
  let savedKey = $state('');
  let cfgWs: string | null = null;
  let configRevision = 0;
  let newer: SelfImprovementConfig | null = $state.raw(null); // saved in another window under unsaved edits
  function formKey(c: SelfImprovementConfig, allow: string): string {
    return JSON.stringify([
      c.enabled,
      c.live_evolve,
      c.cadence_minutes,
      c.lookback_hours,
      c.autonomy,
      c.providers, // Live evolve uses the first provider, so order matters.
      allow.split(',').map((x) => x.trim()).filter(Boolean),
    ]);
  }
  const dirty = $derived(cfg != null && formKey(cfg, allowlistText) !== savedKey);
  // Leaving Settings (or this page) with unsaved edits asks first.
  $effect(() => guardUnsaved(() => dirty, { what: 'the self-improvement settings' }));
  // number inputs bind `null` when cleared; the daemon would answer with a raw
  // deserialize error.
  const formError = $derived.by(() => {
    if (!cfg) return '';
    const whole = (n: unknown) => typeof n === 'number' && Number.isInteger(n) && n >= 1;
    if (!whole(cfg.cadence_minutes)) return '“Run every” must be a whole number of minutes (1 or more).';
    if (!whole(cfg.lookback_hours)) return '“Look back” must be a whole number of hours (1 or more).';
    return '';
  });
  let running = $state(false);
  let busyEdit: string | null = $state(null);
  let busyKind: 'approve' | 'deny' | null = $state(null);

  // Evolve-now state: the most recent per-session evolve result.
  let evolving = $state(false);
  // null = never run; [] = ran, no skill changes; [...] = changed skill refs
  let evolveResult: string[] | null = $state(null);

  const wsId = $derived(ws.currentId);
  // The currently-active / focused session in the workspace — used by "Evolve now".
  const activeSession = $derived(ws.activeSession);

  // Agent CLIs the analysis can run on: the live provider registry (built-ins +
  // custom, e.g. grok), minus the `shell` pseudo-provider — NOT /meta.tools,
  // which also lists non-agent tools like git/clickhouse. Anything already
  // selected is kept so a since-removed provider doesn't silently vanish. Each
  // selected provider yields its own set of suggestions.
  const selectedProviderSet = $derived.by(() => new Set(cfg?.providers ?? []));
  const providerChoices = $derived.by(() => {
    const set = new Set<string>(agentProviders());
    for (const p of cfg?.providers ?? []) set.add(p);
    return [...set];
  });

  function toggleProvider(name: string): void {
    if (!cfg) return;
    const set = new Set(cfg.providers);
    if (set.has(name)) set.delete(name);
    else set.add(name);
    // Always keep at least one provider selected.
    cfg.providers = set.size > 0 ? [...set] : [defaultAgentProvider()];
  }

  // ---------------------------------------------------------------------------
  // Live-refresh driven by improvement_updated WS event (T1).
  // Falls back to a capped 30s poll when the page is visible — the poll is
  // intentionally slower so the WS path is the primary update mechanism.
  // ---------------------------------------------------------------------------

  const POLL_INTERVAL_MS = 30_000;
  const POLL_MAX_TICKS = 20; // stop polling after 10 minutes of inactivity

  // Settings saved, or an edit decided, in another window.
  useResourceSync({ kinds: ['self_improvement'], workspaceId: () => wsId, ignoreOwn: true, refetch: () => (wsId ? load(wsId) : undefined) });

  $effect(() => {
    // Subscribe to improvementBus: re-load whenever the bus fires.
    const _tick = improvementBus.tick;
    if (wsId) void load(wsId);
  });

  // The fallback poll pauses while the window is hidden and never stacks
  // requests (pollWhileVisible), and still gives up after POLL_MAX_TICKS.
  $effect(() => {
    const id = wsId;
    if (!id) return;
    let ticks = 0;
    const poller = pagePollWhileVisible(
      async () => {
        if (++ticks > POLL_MAX_TICKS) {
          poller.stop();
          return;
        }
        await load(id);
      },
      { ms: POLL_INTERVAL_MS, immediate: false }, pageActive,
    );
    return () => poller.stop();
  });

  function adopt(id: string, fresh: SelfImprovementConfig): void {
    cfg = fresh;
    cfgWs = id;
    allowlistText = fresh.skill_allowlist.join('\n');
    savedKey = formKey(fresh, allowlistText);
    savedEnabled = fresh.enabled;
    newer = null;
  }

  // Generation guard: a slow load for workspace A landing after a switch to B
  // used to be ADOPTED (the `cfgWs !== id` branch below), showing A's config
  // under B — and Save then wrote it to B.
  const loads = latestOnly();
  async function load(id: string): Promise<void> {
    const t = loads.begin();
    const live = () => t.current && wsId === id;
    if (cfgWs !== id) {
      // Another workspace's form/runs/edits never stay up while this one loads.
      cfg = null;
      cfgWs = null;
      configRevision++;
      savedEnabled = false;
      loadError = '';
      reviewsError = '';
      runsError = '';
      runs = [];
      pending = [];
    }
    const revision = configRevision;
    loading = true;
    try {
      const [config, recent, edits] = await Promise.allSettled([
        improveApi.getConfig(id),
        improveApi.listRuns(id),
        improveApi.listEdits(id, 'pending'),
      ]);
      if (!live()) return;
      reviewsError = edits.status === 'rejected' ? loadErrorText(edits.reason) : '';
      runsError = recent.status === 'rejected' ? loadErrorText(recent.reason) : '';
      if (edits.status === 'fulfilled') pending = edits.value;
      if (recent.status === 'fulfilled') runs = recent.value;
      // Keep fresh run history, but a poll started before a completed
      // save must never roll the form back to the old configuration.
      if (revision !== configRevision) return;
      if (config.status === 'rejected') {
        loadError = loadErrorText(config.reason);
        return;
      }
      const fresh = config.value;
      if (!cfg || cfgWs !== id || !dirty) adopt(id, fresh);
      else {
        cfg = { ...cfg, last_run_at: fresh.last_run_at, next_run_at: fresh.next_run_at };
        newer = formKey(fresh, fresh.skill_allowlist.join('\n')) === savedKey ? null : fresh;
      }
      loadError = '';
    } finally {
      if (t.current) loading = false;
    }
  }

  // ---------------------------------------------------------------------------
  // Save config
  // ---------------------------------------------------------------------------

  async function save(): Promise<void> {
    if (!wsId || !cfg || cfgWs !== wsId || saving || formError) return;
    const revision = configRevision;
    saving = true;
    try {
      const body = {
        enabled: cfg.enabled,
        cadence_minutes: cfg.cadence_minutes,
        lookback_hours: cfg.lookback_hours,
        skill_allowlist: allowlistText
          .split(/[\n,]/)
          .map((s) => s.trim())
          .filter(Boolean),
        autonomy: cfg.autonomy as Autonomy,
        providers: cfg.providers,
        live_evolve: cfg.live_evolve,
      };
      const id = wsId;
      const saved = await improveApi.putConfig(id, body);
      if (wsId !== id || revision !== configRevision) return;
      configRevision++;
      adopt(id, saved);
      loadError = '';
      toasts.success('Self-improvement settings saved', cfg.enabled ? 'Enabled' : 'Disabled');
    } catch (e) {
      if (revision === configRevision) toastError('Couldn’t save self-improvement settings', e);
    } finally {
      saving = false;
    }
  }

  /** The off state's “Turn on”: saves `enabled` with the rest as loaded. */
  async function turnOn(): Promise<void> {
    if (!cfg || saving || cfgWs !== wsId) return;
    const revision = configRevision;
    cfg.enabled = true;
    await save();
    if (revision === configRevision && cfg && !savedEnabled) cfg.enabled = false;
  }

  // ---------------------------------------------------------------------------
  // Run now
  // ---------------------------------------------------------------------------

  async function runNow(): Promise<void> {
    if (!wsId) return;
    running = true;
    try {
      await improveApi.runNow(wsId);
      toasts.info('Self-reflection run started', 'Reviewing recent sessions…');
      await load(wsId);
    } catch (e) {
      toastError('Couldn’t start a run', e);
    } finally {
      running = false;
    }
  }

  // ---------------------------------------------------------------------------
  // Approve / reject a pending edit
  // ---------------------------------------------------------------------------

  async function act(edit: ImprovementEdit, action: 'approve' | 'reject'): Promise<void> {
    if (!wsId) return;
    busyEdit = edit.id;
    busyKind = action === 'approve' ? 'approve' : 'deny';
    try {
      await improveApi[action](edit.id);
      toasts.success(action === 'approve' ? 'Edit approved and applied' : 'Edit denied', edit.target_ref);
      await load(wsId);
    } catch (e) {
      toastError(`Couldn’t ${action === 'approve' ? 'approve' : 'deny'} the edit`, e);
    } finally {
      busyEdit = null;
      busyKind = null;
    }
  }

  // ---------------------------------------------------------------------------
  // Evolve now — triggers a per-session evolve pass and polls until done,
  // then summarises which skills changed (target === 'skill', status === 'applied').
  // The endpoint is fire-and-forget (returns run_id immediately); we poll
  // GET /improvement/runs/{run_id} at 2s intervals until the run settles.
  // ---------------------------------------------------------------------------

  const EVOLVE_POLL_MS = 2_000;
  const EVOLVE_POLL_MAX = 60; // give up after 2 min
  // The Evolve poll is a plain loop: stop it when the section unmounts (it
  // used to keep polling — and toasting — after leaving Settings).
  let disposed = false;
  $effect(() => () => {
    disposed = true;
  });

  async function evolveNow(): Promise<void> {
    if (!activeSession) {
      toasts.error('No active session', 'Open and focus a session first, then click Evolve.');
      return;
    }
    evolving = true;
    evolveResult = null;
    try {
      const { run_id } = await api.post<{ run_id: string }>(`/sessions/${encodeURIComponent(activeSession.id)}/evolve`);
      // Poll until the run settles.
      let ticks = 0;
      let settled = false;
      let failures = 0;
      while (!settled && ticks < EVOLVE_POLL_MAX) {
        await new Promise((r) => setTimeout(r, EVOLVE_POLL_MS));
        if (disposed) return;
        ticks++;
        // One transient error no longer aborts the whole wait; three in a row do.
        let got: Awaited<ReturnType<typeof improveApi.getRun>>;
        try {
          got = await improveApi.getRun(run_id);
          failures = 0;
        } catch (e) {
          if (++failures >= 3) throw e;
          continue;
        }
        if (disposed) return;
        const { run, edits } = got;
        if (run.status === 'done' || run.status === 'failed' || run.status === 'skipped') {
          settled = true;
          if (run.status === 'done') {
            // Collect the skill target_refs that were applied during this run.
            const changed = edits
              .filter((e) => e.target === 'skill' && e.status === 'applied')
              .map((e) => e.target_ref);
            evolveResult = changed;
            if (changed.length > 0) {
              toasts.success(
                `${plural(changed.length, 'skill')} updated`,
                changed.slice(0, 3).join(', ') + (changed.length > 3 ? '…' : ''),
              );
            } else {
              toasts.info('Evolve complete', 'No skill changes this session.');
            }
            // Refresh runs + pending so the page is up-to-date.
            if (wsId) await load(wsId);
          } else if (run.status === 'failed') {
            toasts.error('Couldn’t evolve the session', run.error ?? 'The run failed without saying why.');
          } else {
            // skipped
            evolveResult = [];
            toasts.info('Evolve skipped', 'Not enough session content to produce improvements.');
          }
        }
      }
      if (!settled) {
        toasts.info('Evolve running', 'The pass is taking longer than expected — check Recent runs.');
      }
    } catch (e) {
      toastError('Couldn’t evolve the session', e);
    } finally {
      evolving = false;
    }
  }

  // ---------------------------------------------------------------------------
  // Display helpers
  // ---------------------------------------------------------------------------

  function fmtDate(s: string | null): string {
    if (!s) return '';
    const d = new Date(s);
    return Number.isNaN(d.getTime()) ? s : SI_TIME_FMT.format(d);
  }

  // a11y-6-01: announce at the state edge — a status element inserted
  // together with its text is not read by VoiceOver/WebKit.
  $effect(() => { if (dirty && !formError) announce('Unsaved changes — Save to apply them.'); });
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('self-improvement')} subtitle="Improve memory and skills from recent sessions">
    {#snippet actions()}
      {#if wsId && cfg}
        <button class="btn small" data-icon="play" data-overflow="1" disabled={running} title="Review recent sessions now" onclick={runNow}>
          <Icon name="play" size={12} /> {running ? 'Starting…' : 'Run now'}
        </button>
        <!-- Evolve now: triggers a per-session evolve pass on the active session. -->
        <button
          class="btn small"
          data-icon="sparkle"
          disabled={evolving || !activeSession}
          title={activeSession ? `Evolve skills from “${activeSession.title}” now` : 'No active session — open one first'}
          onclick={evolveNow}
        >
          <Icon name="sparkle" size={12} /> {evolving ? 'Evolving…' : 'Evolve now'}
        </button>
        <SelfImprovementBulk watch={`${wsId}:${pending.length}:${savedEnabled}`} onchanged={() => wsId && void load(wsId)} />
        {#if savedEnabled}
        <button
          class="btn small primary"
          disabled={saving || !dirty || !!formError}
          title={formError || (dirty ? 'Save these settings' : 'No unsaved changes')}
          onclick={save}
        >
          {saving ? 'Saving…' : 'Save'}
        </button>
        {/if}
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable" onrefresh={wsId && !loading && !saving ? () => load(wsId!) : undefined}>
  <WorkspaceScope />
  <SectionIntro>Otto reviews recent sessions to improve this workspace’s memory and skills.</SectionIntro>

  <div class="si-status" role="status">
    {#if wsId}
      Scheduled improvements · {loadError ? 'Unknown' : !cfg ? 'Checking…' : savedEnabled ? 'Enabled' : 'Disabled'}
    {/if}
  </div>
  {#if wsId}
    {#if reviewsError}
      <LoadState what="pending approvals" error={reviewsError} empty variant="compact" onretry={() => wsId && void load(wsId)} />
    {:else}
    <!-- Pending approvals — first, since they need you. -->
    {#if pending.length > 0}
      <SettingsGroup title="Pending approvals">
        {#snippet actions()}<Badge tone="warn" label={String(pending.length)} />{/snippet}
        {#each pending as e (e.id)}
          <div class="result-row">
            <div class="edit-head">
              <span class="edit-ref mono" title={e.target_ref}>{e.target_ref}</span>
              <Badge label={sentenceCase(e.target)} />
              <Badge label={sentenceCase(e.kind)} />
              <Badge tone={e.risk === 'structural' ? 'bad' : 'neutral'} label={`${sentenceCase(e.risk)} risk`} />
            </div>
            <div class="edit-by"><AgentByline name="Otto" at={e.created_at} /></div>
            {#if e.rationale}
              <div class="rationale">{e.rationale}</div>
            {/if}
            {#if e.evidence.length > 0}
              <div class="evidence dim">Evidence: {e.evidence.join(', ')}</div>
            {/if}
            <details class="diff">
              <summary>Before / after diff</summary>
              <DiffView
                before={e.before_content ?? ''}
                after={e.after_content}
                mode="word"
                contextLines={4}
              />
            </details>
            <ApprovalActions
              busy={busyEdit === e.id ? busyKind : null}
              denyTarget="this edit"
              askReason={false}
              onapprove={() => act(e, 'approve')}
              ondeny={() => act(e, 'reject')}
            />
          </div>
        {/each}
      </SettingsGroup>
    {/if}

    {/if}
  {/if}
  {#if !wsId}
    <!-- No workspace selected -->
    <EmptyState
      variant="page"
      icon="folder"
      title={NO_WORKSPACE}
      body="Self-improvement is per workspace. Pick one from the workspace menu at the top of the sidebar to configure it."
    />
  {:else if !cfg}
    <LoadState what="self-improvement settings" loading={loading || !loadError} error={loadError || null} empty rows={3} onretry={() => wsId && void load(wsId)} />
  {:else}
    {#if loadError}
      <LoadState what="self-improvement" error={loadError} onretry={() => wsId && void load(wsId)} />
    {/if}
    {#if formError}
      <p class="form-note error" use:announceShown={{ text: formError, assertive: true }}>{formError}</p>
    {:else if dirty}
      <p class="form-note unsaved">Unsaved changes — Save to apply them.</p>
    {/if}
    {#if newer}<SavedElsewhere what="Self-improvement" disabled={saving} onshow={() => { if (wsId && newer) adopt(wsId, newer); }} />{/if}
    <!-- Evolve result — shown after an Evolve now completes. -->
    {#if evolveResult !== null}
      <div class="evolve-badge" class:no-change={evolveResult.length === 0} use:announceShown={evolveResult.length === 0 ? 'Evolve finished — no skill changes this session.' : `Evolve finished — ${plural(evolveResult.length, 'skill')} updated.`}>
        <Icon name={evolveResult.length === 0 ? 'info' : 'check'} size={14} />
        <span class="grow">
          {#if evolveResult.length === 0}
            Evolve finished — no skill changes this session.
          {:else}
            {plural(evolveResult.length, 'skill')} updated:
            <span class="evolve-skills mono">{evolveResult.join(', ')}</span>
          {/if}
        </span>
        <button
          class="icon-btn"
          aria-label="Dismiss evolve result"
          title="Dismiss evolve result"
          onclick={() => { evolveResult = null; void focusAppContent(); }}
        ><Icon name="x" size={12} /></button>
      </div>
    {/if}
    <fieldset class="schedule-form" disabled={saving} aria-busy={saving}>
    {#if !savedEnabled}
      <EmptyState variant="page" icon="sparkle" headingLevel={2} title="Self-improvement is off" actionLabel={saving ? 'Turning on…' : 'Turn on'} actionIcon="play" onaction={() => void turnOn()}
        body="Otto isn’t reviewing this workspace’s sessions. Turn it on to improve memory and skills from recent sessions; tune the schedule afterwards." />
    {:else}
    <SettingsGroup title="Schedule">
      <SettingToggle
        label="Review recent sessions on a schedule"
        checked={cfg.enabled}
        testid="si-enabled"
        onchange={(v) => { if (cfg) cfg.enabled = v; }}
      >
        {#if cfg.enabled && cfg.next_run_at}<span title={fmtDate(cfg.next_run_at)}>Next run {rel(cfg.next_run_at)}.</span>{:else if cfg.enabled}Runs after you save.{:else}Off — Run now still works on demand.{/if}
      </SettingToggle>
      <div class="grid2">
        <div class="field">
          <label for="si-cadence">Run every (minutes)</label>
          <input
            id="si-cadence"
            class="input"
            type="number"
            min="1"
            bind:value={cfg.cadence_minutes}
            disabled={!cfg.enabled}
            title={cfg.enabled ? undefined : 'Turn on the schedule to change how often it runs'}
          />
          <span class="hint">{!cfg.enabled ? 'Turn on the schedule to change this.' : cfg.cadence_minutes >= 120 ? `About every ${Math.round(cfg.cadence_minutes / 60)} hours.` : '1 or more; 1440 is once a day.'}</span>
        </div>
        <div class="field">
          <label for="si-lookback">Look back (hours)</label>
          <input id="si-lookback" class="input" type="number" min="1" bind:value={cfg.lookback_hours} />
          <span class="hint">Also used by Run now.</span>
        </div>
      </div>
    </SettingsGroup>

    <SettingsGroup title="What may change">
      <div class="field">
        <label for="si-autonomy">Autonomy</label>
        <select id="si-autonomy" class="input" bind:value={cfg.autonomy}>
          <option value="tiered">Tiered — safe edits auto-apply, risky ones need approval</option>
          <option value="propose">Propose — every edit needs approval</option>
          <option value="auto">Auto — apply every allow-listed edit</option>
        </select>
      </div>
      <div class="field">
        <label for="si-allow">Skill allow-list</label>
        <textarea dir="ltr"
          id="si-allow"
          class="grow input mono"
          style:--min-rows={4}
          bind:value={allowlistText}
          spellcheck="false"
          autocomplete="off"
          placeholder={'support-triage-router\ncode-review'}
        ></textarea>
        <span class="hint">
          Skill names, one per line. Only these skills may be auto-edited; skill edits outside the
          list always queue for approval. Memory edits follow the autonomy policy directly.
        </span>
      </div>
    </SettingsGroup>

    <SettingsGroup title="Agents">
      <div class="field">
        <span class="field-label" id="si-providers-lbl">Providers</span>
        <div class="provider-grid" role="group" aria-labelledby="si-providers-lbl">
          {#each providerChoices as p (p)}
            {@const on = selectedProviderSet.has(p)}
            <button
              type="button"
              class="provider-chip chip"
              aria-pressed={on}
              disabled={on && cfg.providers.length === 1}
              title={on && cfg.providers.length === 1 ? 'At least one provider is required' : undefined}
              onclick={() => toggleProvider(p)}
            >
              {#if on}<Icon name="check" size={12} />{/if}<span>{harnessLabel(p)}</span>
            </button>
          {/each}
        </div>
        <span class="hint">
          Choose at least one provider. Each reviews sessions separately with its default model.
          Evolve now and Live evolve use the first one you selected ({harnessLabel(cfg.providers[0] || 'claude')}).
        </span>
      </div>
      <SettingToggle
        label="Live evolve"
        hint="Improve skills right after each interaction."
        checked={cfg.live_evolve}
        testid="si-live-evolve"
        onchange={(v) => { if (cfg) cfg.live_evolve = v; }}
      />
    </SettingsGroup>
    {/if}
    </fieldset>
  {/if}
  {#if wsId}
    {#if runsError}
      <LoadState what="recent runs" error={runsError} empty variant="compact" onretry={() => wsId && void load(wsId)} />
    {:else if runs.length || (savedEnabled && cfg)}
    <SettingsGroup title="Recent runs">
      {#if runs.length === 0}
        <EmptyState icon="clock" variant="panel" title="No runs yet" body="Turn on the schedule and save, or use Run now." />
      {:else}
        {#each runs as r (r.id)}
          <div class="result-row">
            <div class="run-head">
              <StatusBadge status={runStatus(r.status)} />
              <span class="run-meta dim">
                {sentenceCase(r.trigger)} · {plural(r.sessions_reviewed, 'session')} · {r.applied} applied · {r.pending} pending
              </span>
              <span class="run-time dim" title={fmtDate(r.started_at)}>{rel(r.started_at)}</span>
            </div>
            {#if r.summary}<div class="run-summary dim">{r.summary}</div>{/if}
            {#if r.error}<div class="run-error">{r.error}</div>{/if}
          </div>
        {/each}
      {/if}
    </SettingsGroup>
    {/if}
  {/if}
  </PageBody>
</div>

<style>
  .si-status:not(:empty) { margin-block-end: var(--sp-6); font-size: var(--fs-s); }
  .schedule-form { min-inline-size: 0; margin: 0; padding: 0; border: 0; }
  .form-note {
    margin: 0 0 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .form-note.unsaved {
    color: var(--warning);
  }
  .form-note.error {
    color: var(--danger);
  }
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .field {
    margin: 0;
  }
  .grid2 {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }
  .field-label {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .provider-grid {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .provider-chip :global(svg) {
    flex-shrink: 0;
  }
  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .result-row {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-inline-size: 0;
  }
  .edit-head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    min-width: 0;
  }
  .edit-ref {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .rationale,
  .evidence {
    font-size: var(--fs-s);
  }
  .diff summary {
    font-size: var(--fs-s);
    cursor: pointer;
    color: var(--accent-text);
    inline-size: fit-content;
    margin-block-end: 6px;
  }
  .run-head {
    display: flex;
    align-items: center;
    gap: 8px;
    min-inline-size: 0;
    flex-wrap: wrap;
  }
  .run-meta {
    min-inline-size: 0;
  }
  .run-meta,
  .run-time {
    font-size: var(--fs-s);
  }
  .run-time {
    margin-inline-start: auto;
  }
  .run-summary {
    font-size: var(--fs-s);
  }
  .run-error {
    font-size: var(--fs-s);
    color: var(--danger);
  }
  .dim {
    color: var(--text-dim);
  }
  .grow {
    flex: 1;
    min-width: 0;
  }
  /* Evolve-now result */
  .evolve-badge {
    max-width: var(--settings-col);
    box-sizing: border-box;
    margin: 0 0 12px;
    display: flex;
    align-items: center;
    gap: 8px;
    padding-block: 6px; padding-inline: 12px 8px;
    border-radius: var(--radius-m);
    background: var(--success-soft);
    border: 1px solid color-mix(in srgb, var(--success) 35%, transparent);
    font-size: var(--fs-s);
  }
  .evolve-badge > :global(svg) {
    color: var(--success);
    flex-shrink: 0;
  }
  .evolve-badge.no-change {
    background: var(--surface-2);
    border-color: var(--border);
  }
  .evolve-badge.no-change > :global(svg) {
    color: var(--text-dim);
  }
  .evolve-skills {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  @media (max-width: 640px) {
    .provider-chip { min-block-size: 36px; }
    .grid2 {
      grid-template-columns: 1fr;
    }
  }
</style>
