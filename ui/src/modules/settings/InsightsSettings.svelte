<script lang="ts">
  import { untrack } from 'svelte';
  import { announce, announceShown } from '../../lib/announce.svelte';
  import { plural } from '../../lib/plural';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { toastError } from '../../lib/toastError';
  import { sectionLabel } from './sections';
  import PageBody from '../../lib/components/PageBody.svelte';
  import SectionIntro from './SectionIntro.svelte';
  import SettingToggle from './SettingToggle.svelte';
  import { REPORTS, schedulePreview } from '../../lib/insightsSchedulePreview';
  import { pagePollWhileVisible } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  const pageActive = usePageActive();
  import { useResourceSync } from '../../lib/resourceSync.svelte';
  import { insightsApi } from '../../lib/api/insights';
  import type { InsightsConfig } from '../../lib/api/types';
  import { router } from '../../lib/router.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { contextApi } from '../../lib/api/context';
  import { agentProviders, defaultAgentProvider, harnessLabel } from '../../lib/providers';
  import ModelPicker from '../../lib/components/ModelPicker.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { insightsReadError } from '../../lib/insightsReadError';
  import { loadErrorText } from '../../lib/loadError';

  let cfg: InsightsConfig | null = $state(null);
  let loading = $state(true);
  let loadError = $state('');
  let saving = $state(false);
  // Quiet inline confirmation for the report-agent fields (the checkboxes
  // show their own state; toasting every change was noise).
  // One quiet "Saved" per section (a toggle or select applies immediately —
  // layout.md §4.4), next to the heading of the section that changed.
  let savedIn = $state<'schedule' | 'agent' | null>(null);
  let savedTimer: ReturnType<typeof setTimeout> | null = null;
  let destroyed = false;
  function flashSaved(where: 'schedule' | 'agent'): void {
    if (typeof destroyed === 'boolean' && destroyed) return;
    savedIn = where;
    // a11y-6-01: announced at the state edge, not by the inserted tick.
    announce('Saved');
    if (savedTimer) clearTimeout(savedTimer);
    savedTimer = setTimeout(() => {
      savedTimer = null;
      savedIn = null;
    }, 2500);
  }
  $effect(() => () => {
    destroyed = true;
    if (savedTimer) {
      clearTimeout(savedTimer);
      savedTimer = null;
    }
    if (modelSaveTimer) {
      clearTimeout(modelSaveTimer);
      modelSaveTimer = null;
    }
  });

  // Reports are written by the bundled `insights` skill: say whether it's
  // installed instead of only telling people it's required (a schedule with
  // the skill missing produced nothing, silently). Unknown (no access to the
  // bundled list) = say nothing extra.
  let skillState = $state<'installed' | 'missing' | null>(null);
  $effect(() => {
    void contextApi
      .listBundled()
      .then((list) => {
        const sk = list.find((x) => x.name === 'insights');
        skillState = sk ? (sk.state === 'not_installed' ? 'missing' : 'installed') : null;
      })
      .catch(() => (skillState = null));
  });
  const anyOn = $derived.by(() => {
    const c = cfg as InsightsConfig | null;
    return !!c && (c.daily || c.weekly || c.monthly);
  });
  const preview = $derived(schedulePreview(cfg));
  let previewError = $state(false);
  // Refresh a visible forecast after a boundary or a report finishes. A
  // save cancels the old read. Leave in-progress provider/model edits alone.
  $effect(() => {
    if (!anyOn || saving) return;
    previewError = false;
    const poll = pagePollWhileVisible(async signal => {
      try {
        const current = await insightsApi.getConfig(signal);
        if (!cfg || signal.aborted || saving) return;
        const { daily, weekly, monthly, schedule_preview, schedule_status } = current;
        cfg = { ...cfg, daily, weekly, monthly, schedule_preview, schedule_status };
        previewError = false;
      } catch {
        if (!signal.aborted) previewError = true;
        return false;
      }
    }, {
      immediate: false,
      get ms() {
        const remaining = preview.earliest - Date.now();
        return Math.min(preview.running.length ? 15_000 : 60_000, remaining > 0 ? remaining + 250 : Infinity);
      },
    }, pageActive);
    return () => poll.stop();
  });
  // A provider/model change made while another save is in flight is queued
  // (merged) and sent right after — it used to be dropped while the picker
  // kept showing it, so the reports ran on the old model.
  let queuedAgent: Partial<InsightsConfig> | null = null;
  let failedAgent: Partial<InsightsConfig> | null = $state(null);
  /** The settings changed elsewhere while an edit here was still being saved. */
  let recheck = $state(false);
  /** Another report agent was saved elsewhere while this one waits for Retry. */
  let agentChanged = $state(false);
  let agentSaveError = $state('');
  // Local model draft — the picker's free-text path fires per keystroke, so we
  // debounce the PUT instead of racing saveAgent's `saving` guard.
  let modelDraft = $state('');
  let modelSaveTimer: ReturnType<typeof setTimeout> | null = $state(null);
  function onModelChange(m: string): void {
    // The draft belongs to the picker that produced it, even if a pending
    // provider write later rolls cfg back to the last acknowledged pair.
    const provider = failedAgent?.provider ?? cfg?.provider ?? '';
    modelDraft = m;
    savedIn = null;
    if (modelSaveTimer) clearTimeout(modelSaveTimer);
    modelSaveTimer = setTimeout(() => { modelSaveTimer = null; void saveAgent({ provider, model: m }, true); }, 500);
  }

  // ---------------------------------------------------------------------------
  // Load on mount
  // ---------------------------------------------------------------------------

  $effect(() => {
    void load();
  });

  let loaded = false;
  let loadSeq = 0;
  async function load(): Promise<void> {
    if (loaded) return;
    const seq = ++loadSeq;
    loaded = true;
    loading = true;
    loadError = '';
    try {
      const next = await insightsApi.getConfig();
      if (seq !== loadSeq) return;
      cfg = next;
      modelDraft = next.model || '';
    } catch (e) {
      if (seq !== loadSeq) return;
      loaded = false; // let Retry load again
      loadError = insightsReadError('schedule', e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }

  // Changed in another window or on another device: show it. A provider or
  // model edit still on its way is left alone, and the settings are read once
  // it is settled. One waiting for Retry stays too, on top of what is saved
  // now, so Retry never sends an old schedule back.
  async function followSaved(): Promise<void> {
    const editing = (): boolean => saving || !!queuedAgent || modelSaveTimer !== null;
    if (!cfg) return load();
    if (editing()) { recheck = true; return; }
    const was = cfg;
    try {
      const next = await insightsApi.getConfig();
      if (destroyed) return;
      if (editing() || cfg !== was) { recheck = true; return; }
      if (!failedAgent) modelDraft = next.model || '';
      else if (next.provider !== was.provider || (next.model || '') !== (was.model || '')) agentChanged = true;
      cfg = next;
    } catch {
      /* what is shown stays; the next cue or a reconnect reads again */
    }
  }
  $effect(() => {
    if (!recheck || saving || modelSaveTimer !== null) return;
    untrack(() => { recheck = false; void followSaved(); });
  });
  useResourceSync({ kinds: ['insights_config'], ignoreOwn: true, refetch: followSaved });

  // ---------------------------------------------------------------------------
  // PUT on every toggle change (optimistic + revert on failure)
  // ---------------------------------------------------------------------------

  /** Persist a provider/model change (which agent generates the reports). */
  async function saveAgent(patch: Partial<InsightsConfig>, preserveDraft = false): Promise<void> {
    if (!cfg) return;
    if ('provider' in patch && !preserveDraft) {
      if (modelSaveTimer) clearTimeout(modelSaveTimer);
      modelSaveTimer = null;
      modelDraft = patch.model ?? '';
    }
    if (saving) {
      queuedAgent = { ...(queuedAgent ?? {}), ...patch };
      return;
    }
    const next: InsightsConfig = { ...cfg, ...patch };
    const prev = cfg;
    cfg = next;
    failedAgent = null;
    saving = true;
    try {
      cfg = await insightsApi.putConfig(next);
      failedAgent = null;
      agentChanged = false;
      agentSaveError = '';
      if (!queuedAgent && !modelSaveTimer) flashSaved('agent');
    } catch (e) {
      cfg = prev;
      // Keep the newest coherent pair for explicit Retry. Do not drain a
      // provider's queued model into the provider restored by rollback.
      failedAgent = { provider: next.provider, ...queuedAgent, model: modelDraft };
      queuedAgent = null;
      if (modelSaveTimer) clearTimeout(modelSaveTimer);
      modelSaveTimer = null;
      agentSaveError = loadErrorText(e);
      toastError('Couldn’t save the report agent', e);
    } finally {
      saving = false;
    }
    await drainQueuedAgent();
  }

  async function drainQueuedAgent(): Promise<void> {
    if (!queuedAgent) return;
    const patch = queuedAgent;
    queuedAgent = null;
    await saveAgent(patch, true);
  }

  async function retryAgent(): Promise<void> {
    if (failedAgent && !saving && !modelSaveTimer) await saveAgent(failedAgent, true);
  }

  async function toggle(key: keyof InsightsConfig): Promise<void> {
    if (!cfg || saving) return;
    const next: InsightsConfig = { ...cfg, [key]: !cfg[key] };
    const prev = cfg;
    cfg = next; // optimistic
    saving = true;
    try {
      cfg = await insightsApi.putConfig(next);
      flashSaved('schedule');
    } catch (e) {
      cfg = prev; // revert
      toastError(`Couldn’t turn ${String(key)} reports ${next[key] ? 'on' : 'off'}`, e);
    } finally {
      saving = false;
    }
    await drainQueuedAgent();
  }
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('insights')} subtitle="Scheduled HTML reports about your Otto activity" />
  <PageBody width="readable">
  <SectionIntro>
    Otto checks for the latest missed report of each kind when it opens, then about once an hour.
    <button class="intro-link" onclick={() => router.go('insights')}>View report history</button>
  </SectionIntro>

  {#if !cfg}
    <LoadState what="insights settings" loading={loading || !loadError} error={loadError || null} empty rows={3} onretry={() => void load()} />
  {:else}
    {#if skillState === 'missing'}
      <p class="skill-warn" role={anyOn ? 'alert' : undefined}>
        <Icon name="warning" size={12} />
        <span>The <span class="mono">insights</span> skill isn’t installed, so {anyOn ? 'scheduled reports can’t be generated' : 'reports can’t be generated yet'}.</span>
        <button class="btn small" onclick={() => router.go('skills-eval/bundled')}>Open Skills Lab → Bundled</button>
      </p>
    {/if}
    <h2 class="section-title">Schedule {#if savedIn === 'schedule'}<span class="saved">Saved</span>{/if}</h2>
    <div class="card toggles">
      {#each REPORTS as row (row.key)}
        {@const st = cfg.schedule_status?.[row.key]}
        <SettingToggle label={row.label} hint={row.hint} checked={cfg[row.key]} disabled={saving} onchange={() => toggle(row.key)} />
        {#if cfg[row.key] && st}
          <div class="sched-status" class:warn={!st.no_activity}>
            <span class="sched-meta">
              {#if st.no_activity}
                {st.period}: no agent sessions recorded.
              {:else}
                {st.period}: {st.last_error || 'last scheduled run did not produce a report'} ({plural(st.attempts, 'attempt')}{st.gave_up ? ', paused' : ''}).
              {/if}
            </span>
          </div>
        {/if}
      {/each}
    </div>
    {#if anyOn}
      <section aria-label="Schedule preview" class="forecast">
        {#if saving || previewError}
          <strong>Schedule unconfirmed</strong>
          {saving ? 'Saving changes…' : 'Otto will check again automatically.'}
        {:else}
          {#if skillState === 'missing'}
            <strong>Schedule unconfirmed</strong>
            <p>Install the insights skill to run eligible reports.</p>
          {:else if preview.next}
            <strong>Next scheduled report</strong>
            <p>{preview.labels.join(', ')} · eligible from {preview.next} <bdi>{preview.zone}</bdi></p>
          {:else}
            <strong>Schedule unconfirmed</strong> · {preview.unknown.join(', ')}
          {/if}
          {#if preview.due.length}
            <strong>Due on reopen</strong>
            <ul>{#each preview.due as period (period)}<li>{period}</li>{/each}</ul>
          {:else if !preview.unknown.length}
            <p>No reports due on reopen.</p>
          {/if}
          {#each preview.running as period (period)}<p>In progress · {period}</p>{/each}
          {#each preview.paused as period (period)}<p>Paused · {period}</p>{/each}
        {/if}
      </section>
    {/if}

    <h2 class="section-title">Report agent {#if savedIn === 'agent'}<span class="saved">Saved</span>{/if}</h2>
    {#if agentSaveError}
      <p use:announceShown={{ text: agentSaveError, assertive: true }}>{agentSaveError} <button class="btn small" disabled={saving || !!modelSaveTimer} onclick={retryAgent}>Retry saving report agent</button><!-- ui-guards: allow — retries a failed save action, not a load --></p>
      {#if agentChanged}
        <p class="note" use:announceShown={'Another report agent was saved elsewhere.'}>Another report agent was saved in another window or on another device: {cfg.provider || 'default provider'}, {cfg.model || 'default model'}. Retry replaces it with the one below.</p>
      {/if}
    {/if}
    <div class="card agent-row">
      <div class="field agent-field">
        <label for="ins-provider">Provider</label>
        <select
          id="ins-provider"
          class="input"
          value={(failedAgent?.provider ?? cfg.provider) || ''}
          disabled={saving}
          onchange={(e) => {
            // A model belongs to its provider — drop it rather than send a
            // Claude model id to codex.
            modelDraft = '';
            void saveAgent({ provider: e.currentTarget.value, model: '' });
          }}
        >
          <option value="">Default ({harnessLabel(defaultAgentProvider())})</option>
          {#each agentProviders() as p (p)}<option value={p}>{harnessLabel(p)}</option>{/each}
        </select>
      </div>
      <!-- Catalog-backed; hides itself when the provider has no model-flag
           template. Empty provider = default → resolve for the model list. -->
      <div class="agent-field model">
        <ModelPicker
          provider={(failedAgent?.provider ?? cfg.provider) || defaultAgentProvider()}
          value={modelDraft}
          hint="Model the report agent runs with (blank = the provider’s default)."
          onchange={onModelChange}
        />
      </div>
    </div>

    <p class="note">
      {#if skillState === 'installed'}
        Written by the installed <span class="mono">insights</span> skill.
      {:else if skillState === null}
        Requires the <span class="mono">insights</span> skill to be installed
        (<button class="link" onclick={() => router.go('skills-eval/bundled')}>Skills Lab → Bundled</button>).
      {/if}
    </p>
  {/if}
  </PageBody>
</div>

<style>
  /* Section chrome: shared PageHeader bar + scrolling PageBody. */
  .settings-section {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
  }
  .section-title {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .saved {
    font-weight: 500;
    letter-spacing: 0;
    text-transform: none;
    color: var(--success);
  }
  .toggles {
    display: flex;
    flex-direction: column;
    padding: 4px 16px;
    max-width: var(--settings-col);
  }
  /* Rows stacked in one card read as a list. */
  .toggles > :global(.st + .st) {
    border-top: 1px solid var(--border);
  }
  .sched-status {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    padding: 0 0 10px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sched-status.warn {
    color: var(--warning);
  }
  .sched-meta {
    flex: 1;
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .forecast {
    margin-block-start: var(--sp-5);
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .forecast strong { color: var(--text); }
  .forecast p, .forecast ul { margin: var(--sp-1) 0 var(--sp-4); }
  .forecast ul { padding-inline-start: var(--sp-6); }
  .agent-row {
    display: flex;
    align-items: flex-start;
    gap: 16px;
    padding: 12px 16px;
    max-width: var(--settings-col);
    flex-wrap: wrap;
  }
  .agent-field {
    margin: 0;
    min-width: min(180px, 100%);
    max-width: 100%;
  }
  .agent-field.model {
    flex: 1;
    min-width: min(240px, 100%);
  }
  .note {
    margin: 14px 0 0;
    max-width: var(--settings-col);
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.6;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    padding: 1px 4px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .skill-warn {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    margin: 0 0 14px;
    padding: 8px 12px;
    max-width: var(--settings-col);
    box-sizing: border-box;
    border: 1px solid color-mix(in srgb, var(--warning) 35%, transparent);
    border-radius: var(--radius-m);
    background: var(--warning-soft);
    font-size: var(--fs-s);
  }
  .skill-warn > :global(svg) {
    flex-shrink: 0;
    color: var(--warning);
  }
  .skill-warn > span {
    flex: 1 1 15em;
    min-width: 0;
  }
  .link {
    border: none;
    background: none;
    padding: 0;
    font: inherit;
    color: var(--accent-text);
    cursor: pointer;
    text-decoration: underline;
  }
</style>
