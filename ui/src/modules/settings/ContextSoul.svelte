<script lang="ts">
  import { announce, announceShown } from '../../lib/announce.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import { NO_WORKSPACE } from '../../lib/labels';
  import { toastError } from '../../lib/toastError';
  import { sectionLabel } from './sections';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import SectionIntro from './SectionIntro.svelte';
  import WorkspaceScope from './WorkspaceScope.svelte';
  import SettingToggle from './SettingToggle.svelte';
  import SettingsGroup from './SettingsGroup.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  // Context & Soul settings page: per-workspace context provisioning. Pick which
  // library skills are active, which soul (persona) to use, free-form extra
  // context, and whether to inline the workspace MEMORY.md. A "Materialize now"
  // button per provider (claude / codex / agy) writes the resolved context into
  // the workspace's native CLI files on demand.
  import { onDestroy } from 'svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { contextApi } from '../../lib/api/context';
  import type {
    ContextPreviewReq,
    LibrarySkill,
    LibrarySoul,
    UpdateWorkspaceContextReq,
    WorkspaceContextConfig,
  } from '../../lib/api/types';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { agentProviders, defaultAgentProvider } from '../../lib/providers';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import ContextPreview from '../agents/ContextPreview.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { openMemoryReview } from './memoryReview/openMemoryReview';
  import ContextDiagnostics from './ContextDiagnostics.svelte';
  import {
    DEFAULT_CONTEXT_WINDOW_TOKENS,
    DEFAULT_MIN_USER_REQUEST_TOKENS,
    DEFAULT_RESPONSE_HEADROOM_TOKENS,
    type ContextProvider,
  } from '../../lib/contextMemory';
  import { contextMemoryApi } from '../../lib/contextMemoryApi';

  // ---------------------------------------------------------------------------
  // State
  // ---------------------------------------------------------------------------

  let cfg: WorkspaceContextConfig | null = $state(null);
  let skills: LibrarySkill[] = $state.raw([]);
  let souls: LibrarySoul[] = $state.raw([]);
  let loading = $state(false);
  let saving = $state(false);
  let error = $state('');
  let references = $state('');
  let artifacts = $state('');
  let generation = 0;
  const editing = $derived(auth.me?.is_root || ws.current?.my_role === 'admin');
  const canMaterialize = $derived(auth.me?.is_root || ['admin', 'editor'].includes(ws.current?.my_role ?? ''));
  const lines = (text: string) => text.split('\n').map((line) => line.trim()).filter(Boolean);
  onDestroy(() => { generation++; });
  let materializing: string | null = $state(null);

  // "All active" vs explicit selection. When true, cfg.skills is null (every
  // library skill is active). When false, cfg.skills is the explicit list.
  let allSkills = $state(true);
  // Explicit selection (a Set of skill names) — only meaningful when !allSkills.
  let selectedSkills: Set<string> = $state(new Set());

  const wsId = $derived(ws.currentId);

  // Matches otto_context::materialize::delivers_context. Gemini and Muse
  // instead have a separate opt-in for curated background text in Threads.
  const MATERIALIZE_PROVIDERS = ['claude', 'codex', 'agy', 'grok', 'opencode', 'pi'] as const;
  const threadProviders = [['gemini', 'Gemini'], ['muse', 'Muse']] as const;
  function setThreadContext(provider: 'gemini' | 'muse', enabled: boolean) {
    if (!cfg) return;
    const next = new Set(cfg.thread_context_providers ?? []);
    if (enabled) next.add(provider);
    else next.delete(provider);
    cfg.thread_context_providers = [...next].sort();
  }

  function sharedText(c: WorkspaceContextConfig) {
    return [
      ['Goal', c.goal_md],
      ['Shared instructions', c.extra_context_md],
      ['Workspace memory', c.memory_md],
      ['Decisions', c.decisions_md],
      ['References', lines(references).join('\n')],
      ['Artifacts', lines(artifacts).join('\n')],
    ].filter(([, text]) => text.trim());
  }

  // Which provider the dry-run preview targets. Seed from the configured default
  // agent, constrained to the materializable set (fall back to the first one).
  let previewProvider = $state(
    (MATERIALIZE_PROVIDERS as readonly string[]).includes(defaultAgentProvider())
      ? defaultAgentProvider()
      : MATERIALIZE_PROVIDERS[0],
  );
  // The not-yet-saved selection, fed to the preview so it reflects in-flight
  // edits (skills/soul/extra/memory) rather than only what's persisted.
  function buildPreviewOverrides(c: WorkspaceContextConfig): ContextPreviewReq {
    return {
      skills: allSkills ? null : [...selectedSkills],
      soul: c.soul,
      extra_context_md: c.extra_context_md,
      goal_md: c.goal_md,
      memory_md: c.memory_md,
      decisions_md: c.decisions_md,
      references: lines(references),
      artifacts: lines(artifacts),
      include_memory: c.include_memory,
      include_repo_map: c.include_repo_map ?? false,
    };
  }

  // Agent CLIs offered for materialization: the live registry, restricted to the
  // providers whose context bundle the backend can actually write.
  const providers = $derived(
    agentProviders().filter((p) => (MATERIALIZE_PROVIDERS as readonly string[]).includes(p)),
  );

  // Server-backed diagnostics & request-budget state (OT-07.04, 05, 06, 10, 13, 17).
  let compareWithProvider = $state<ContextProvider>('codex');
  let contextWindowTokens = $state<number>(DEFAULT_CONTEXT_WINDOW_TOKENS);
  let minUserRequestTokens = $state<number>(DEFAULT_MIN_USER_REQUEST_TOKENS);
  let responseHeadroomTokens = $state<number>(DEFAULT_RESPONSE_HEADROOM_TOKENS);
  let diagRefreshSeq = $state(0);

  // ---------------------------------------------------------------------------
  // Load on workspace change
  // ---------------------------------------------------------------------------

  $effect(() => {
    const id = wsId;
    if (id) void load(id);
    else { generation++; cfg = null; loading = false; error = ''; }
  });

  // What Save would send, as a string — compared against the last loaded /
  // saved value so Save stays disabled until something actually changed.
  function draftKey(c: WorkspaceContextConfig): string {
    return JSON.stringify({
      skills: allSkills ? null : [...selectedSkills].sort(),
      soul: c.soul ?? null,
      extra: c.extra_context_md ?? '',
      goal: c.goal_md ?? '',
      memory: c.memory_md ?? '',
      decisions: c.decisions_md ?? '',
      references: lines(references),
      artifacts: lines(artifacts),
      include_memory: !!c.include_memory,
      include_repo_map: !!c.include_repo_map,
      thread_context_providers: [...(c.thread_context_providers ?? [])].sort(),
      min_user_request_tokens: Math.max(0, Number(minUserRequestTokens) || 0),
    });
  }
  let savedKey = $state('');
  const dirty = $derived(!!cfg && draftKey(cfg) !== savedKey);
  // Leaving Settings (or this page) with unsaved edits asks first.
  $effect(() => guardUnsaved(() => dirty && !!editing, { what: 'the workspace context' }));
  let loadError = $state('');

  function accept(value: WorkspaceContextConfig) {
    cfg = { ...value, goal_md: value.goal_md ?? '', memory_md: value.memory_md ?? '', decisions_md: value.decisions_md ?? '', references: value.references ?? [], artifacts: value.artifacts ?? [], context_version: value.context_version ?? 0 };
    references = cfg.references.join('\n');
    artifacts = cfg.artifacts.join('\n');
    allSkills = cfg.skills === null;
    selectedSkills = new Set(cfg.skills ?? []);
    savedKey = draftKey(cfg);
  }

  let skillsError = $state('');
  let soulsError = $state('');
  let skillsLoading = $state(false);
  let soulsLoading = $state(false);

  async function retrySkills(): Promise<void> {
    const request = generation;
    skillsLoading = true;
    skillsError = '';
    try {
      const next = await contextApi.listSkills();
      if (request === generation) skills = next;
    } catch (e) {
      if (request === generation) skillsError = loadErrorText(e);
    } finally {
      if (request === generation) skillsLoading = false;
    }
  }

  async function retrySouls(): Promise<void> {
    const request = generation;
    soulsLoading = true;
    soulsError = '';
    try {
      const next = await contextApi.listSouls();
      if (request === generation) souls = next;
    } catch (e) {
      if (request === generation) soulsError = loadErrorText(e);
    } finally {
      if (request === generation) soulsLoading = false;
    }
  }

  async function load(id: string): Promise<void> {
    const request = ++generation;
    loading = true; saving = false; cfg = null; error = ''; loadError = '';
    skillsError = ''; soulsError = '';
    skillsLoading = false; soulsLoading = false; skills = []; souls = [];
    materializing = null;
    try {
      const hasBudgetApi =
        typeof contextMemoryApi !== 'undefined' &&
        typeof contextMemoryApi.getRequestBudget === 'function';
      const budgetPromise = hasBudgetApi
        ? contextMemoryApi.getRequestBudget(id)
        : Promise.resolve({ request_budget: null });
      const [cfgRes, skillsRes, soulsRes, budgetRes] = await Promise.allSettled([
        contextApi.getWorkspaceContext(id),
        contextApi.listSkills(),
        contextApi.listSouls(),
        budgetPromise,
      ]);
      if (request !== generation || wsId !== id) return;
      if (cfgRes.status === 'rejected') {
        loadError = loadErrorText(cfgRes.reason);
        return;
      }
      if (hasBudgetApi) {
        if (budgetRes.status === 'fulfilled' && budgetRes.value?.request_budget) {
          const b = budgetRes.value.request_budget;
          contextWindowTokens = b.context_window_tokens;
          minUserRequestTokens = b.min_user_request_tokens;
          responseHeadroomTokens = b.response_headroom_tokens;
        } else {
          contextWindowTokens = DEFAULT_CONTEXT_WINDOW_TOKENS;
          minUserRequestTokens = DEFAULT_MIN_USER_REQUEST_TOKENS;
          responseHeadroomTokens = DEFAULT_RESPONSE_HEADROOM_TOKENS;
        }
      }
      accept(cfgRes.value);
      if (typeof diagRefreshSeq === 'number') diagRefreshSeq += 1;
      if (skillsRes.status === 'fulfilled') skills = skillsRes.value;
      else skillsError = loadErrorText(skillsRes.reason);
      if (soulsRes.status === 'fulfilled') souls = soulsRes.value;
      else soulsError = loadErrorText(soulsRes.reason);
    } finally {
      if (request === generation && wsId === id) loading = false;
    }
  }

  // ---------------------------------------------------------------------------
  // Skill selection helpers
  // ---------------------------------------------------------------------------

  function toggleAllSkills(checked: boolean): void {
    if (!checked && (skillsError || skillsLoading)) return;
    allSkills = checked;
    if (!checked && selectedSkills.size === 0) {
      // Switching to explicit selection: pre-select everything so the user
      // starts from "all" and trims down rather than from an empty set.
      selectedSkills = new Set(skills.map((s) => s.name));
    }
  }

  function toggleSkill(name: string, checked: boolean): void {
    const next = new Set(selectedSkills);
    if (checked) next.add(name);
    else next.delete(name);
    selectedSkills = next;
  }

  // ---------------------------------------------------------------------------
  // Save config
  // ---------------------------------------------------------------------------

  async function save(): Promise<void> {
    const id = wsId; const current = cfg; const request = generation;
    if (!id || !current || !editing || saving || loading || !dirty) return;
    saving = true; error = '';
    try {
      const body: UpdateWorkspaceContextReq = {
        skills: allSkills ? null : [...selectedSkills], soul: current.soul,
        extra_context_md: current.extra_context_md,
        goal_md: current.goal_md, memory_md: current.memory_md, decisions_md: current.decisions_md,
        references: lines(references), artifacts: lines(artifacts), context_version: current.context_version,
        include_memory: current.include_memory, include_repo_map: current.include_repo_map ?? false,
        thread_context_providers: current.thread_context_providers ?? [],
      };
      const saved = await contextApi.updateWorkspaceContext(id, body);
      if (request !== generation || wsId !== id) return;
      if (
        typeof contextMemoryApi !== 'undefined' &&
        typeof contextMemoryApi.putRequestBudget === 'function'
      ) {
        const reserve = Math.max(0, Number(minUserRequestTokens) || 0);
        const savedBudget = await contextMemoryApi.putRequestBudget(id, {
          context_window_tokens: contextWindowTokens,
          min_user_request_tokens: reserve,
          response_headroom_tokens: responseHeadroomTokens,
        });
        if (request !== generation || wsId !== id) return;
        if (savedBudget?.request_budget) {
          contextWindowTokens = savedBudget.request_budget.context_window_tokens;
          minUserRequestTokens = savedBudget.request_budget.min_user_request_tokens;
          responseHeadroomTokens = savedBudget.request_budget.response_headroom_tokens;
        }
      }
      accept(saved);
      diagRefreshSeq += 1;
      toasts.success('Workspace context saved', 'Used when agent sessions start or restart.');
    } catch (e) {
      if (request === generation && wsId === id) {
        error = loadErrorText(e);
        toasts.error('Couldn’t save workspace context', error);
      }
    } finally {
      if (request === generation && wsId === id) saving = false;
    }
  }

  // ---------------------------------------------------------------------------
  // Materialize now
  // ---------------------------------------------------------------------------

  async function materialize(provider: string): Promise<void> {
    const id = wsId;
    if (!id || !canMaterialize || materializing) return;
    const request = generation;
    materializing = provider;
    try {
      const resp = await contextApi.materialize(id, provider);
      if (generation !== request || wsId !== id) return;
      const result = resp.provider_results.find((r) => r.provider === provider);
      if (!result || result.skipped) {
        toasts.info(`${provider}: nothing to write`, 'Its context files were already up to date.');
      } else if (result.files_written.length === 0) {
        toasts.info(`Materialized ${provider}`, 'No files written.');
      } else {
        toasts.success(
          `Materialized ${provider}`,
          result.files_written.join(', '),
        );
      }
    } catch (e) {
      if (generation === request && wsId === id) toastError(`Couldn’t materialize ${provider}`, e);
    } finally {
      if (generation === request && wsId === id) materializing = null;
    }
  }

  // a11y-6-01: announce at the state edge — a status element inserted
  // together with its text is not read by VoiceOver/WebKit.
  $effect(() => { if (dirty && editing && !error) announce('Unsaved changes — Save to apply them.'); });
</script>

<div class="settings-section">
  <PageHeader title={sectionLabel('context-soul')} subtitle="Shared goals, instructions and memory for sessions">
    {#snippet actions()}
      {#if cfg && editing}
        <button
          class="btn small primary"
          disabled={saving || loading || !dirty}
          title={dirty ? 'Save workspace context' : 'No unsaved changes'}
          onclick={save}
        >
          {saving ? 'Saving…' : 'Save'}
        </button>
      {/if}
    {/snippet}
  </PageHeader>
  <PageBody width="readable" onrefresh={wsId && !dirty && !loading && !saving ? () => load(wsId!) : undefined}>
  <WorkspaceScope />
  <SectionIntro>Choose the context agents receive in this workspace. Gemini and Muse have separate sharing controls for Threads.</SectionIntro>

  <div class="form-note" role="status">
    {#if wsId && cfg}
      {ws.current?.name} · Saved revision {cfg.context_version}. {dirty ? 'Preview includes unsaved edits.' : 'New and restarted sessions use the saved context.'}
    {:else if wsId && loadError}
      {ws.current?.name} · Saved revision unknown.
    {/if}
  </div>
  {#if !wsId}
    <!-- No workspace selected -->
    <EmptyState
      variant="page"
      icon="folder"
      title={NO_WORKSPACE}
      body="Workspace context belongs to a workspace. Pick one from the workspace menu at the top of the sidebar to edit its shared project context."
    />
  {:else if (loading && !cfg) || (!cfg && loadError)}
    <LoadState what="workspace context" loading={loading} error={loadError} empty rows={4} onretry={() => wsId && load(wsId)} />
  {:else if cfg}
    <p class="meta">
      <Icon name="folder" size={12} />
      <span class="path mono" title={ws.current?.root_path}>{ws.current?.root_path}</span>
    </p>
    {#if !editing}<p class="readonly"><strong>Read-only.</strong> Workspace administrators can edit shared context.</p>{/if}
    {#if dirty && editing && !error}<p class="form-note unsaved">Unsaved changes — Save to apply them.</p>{/if}
    {#if error}
      <div class="save-err" use:announceShown={{ text: `Couldn’t save workspace context. ${error}`, assertive: true }}>
        <p><strong>Couldn’t save workspace context.</strong> <span class="dim">{error}</span></p>
        <p class="dim">Your draft is still here. Save again, or reload to replace it with the saved version.</p>
        <button class="btn small" disabled={saving} onclick={() => wsId && load(wsId)}>Reload saved context</button>
      </div>
    {/if}
    <!-- Config form: one fieldset (so read-only / saving disables it all),
         split into the same section-title + card blocks as every other
         Settings page. -->
    <fieldset class="cs-form" disabled={!editing || saving || loading}>
      <legend class="sr-only">Workspace context</legend>
      <SettingsGroup title="Skills & soul">
        <!-- Active skills -->
        <div class="field">
          <span class="lbl" id="cs-skills-lbl">Active skills</span>
          <SettingToggle label="All library skills active" hint="Turn this off to choose which skills this workspace’s agents get." checked={allSkills}
            disabled={!!skillsError || skillsLoading} onchange={(v) => toggleAllSkills(v)} />
          {#if skillsError || skillsLoading}
            <LoadState what="the skills list" variant="compact" loading={skillsLoading} error={skillsError} empty onretry={() => void retrySkills()} />
          {:else if !allSkills}
            {#if skills.length === 0}
              <span class="hint">The library has no skills yet. Add some in Settings → Context library.</span>
            {:else if skills.length > 0}
              <div class="skill-grid" role="group" aria-labelledby="cs-skills-lbl">
                {#each skills as s (s.name)}
                  <label class="skill-row" title={s.description ? `${s.name} — ${s.description}` : s.name}>
                    <input
                      type="checkbox"
                      checked={selectedSkills.has(s.name)}
                      onchange={(e) => toggleSkill(s.name, e.currentTarget.checked)}
                    />
                    <span class="skill-name mono">{s.name}</span>
                    {#if s.description}
                      <span class="skill-desc dim">{s.description}</span>
                    {/if}
                  </label>
                {/each}
              </div>
            {/if}
            <span class="hint">
              {selectedSkills.size} of {skills.length} checked. Only the checked skills are injected into this workspace’s agents.
            </span>
          {/if}
        </div>

        <!-- Soul -->
        <div class="field">
          <label for="cs-soul">Soul</label>
          {#if soulsError || soulsLoading}
            <LoadState what="the souls list" variant="compact" loading={soulsLoading} error={soulsError} empty={false} onretry={() => void retrySouls()} />
          {/if}
          <select
            id="cs-soul"
            disabled={!!soulsError || soulsLoading}
            class="input soul"
            value={cfg.soul ?? ''}
            onchange={(e) => cfg && (cfg.soul = e.currentTarget.value === '' ? null : e.currentTarget.value)}
          >
            <option value="">Global default</option>
            {#if cfg.soul && !souls.some(s => s.name === cfg?.soul)}
              <option value={cfg.soul}>{cfg.soul} (unavailable)</option>
            {/if}
            {#each souls as s (s.name)}
              <option value={s.name}>{s.name}</option>
            {/each}
          </select>
          <span class="hint">
            The persona injected into every interaction here. “Global default” uses the default soul set in
            Settings → Context library.
          </span>
        </div>
      </SettingsGroup>

      <SettingsGroup title="Project context">
        <div class="field">
          <label for="cs-goal">Goal</label>
          <textarea dir="auto" id="cs-goal" class="input" rows={2} bind:value={cfg.goal_md} maxlength="32000" placeholder="Ship the v2 billing API by March"></textarea>
          <span class="hint">What this workspace is working toward.</span>
        </div>
        <!-- Extra context -->
        <div class="field">
          <label for="cs-extra">Shared instructions</label>
          <textarea dir="auto"
            id="cs-extra"
            class="input mono"
            rows={6}
            bind:value={cfg.extra_context_md}
            spellcheck="false"
            placeholder="Always run the tests before committing."
          ></textarea>
          <span class="hint">Markdown, added to the context Otto hands each new or restarted agent session (kept outside the repo — your CLAUDE.md / AGENTS.md aren’t edited).</span>
        </div>

        <div class="field">
          <label for="cs-shared-memory">Workspace memory</label>
          <textarea dir="auto" id="cs-shared-memory" class="input" rows={4} bind:value={cfg.memory_md} maxlength="32000" placeholder="The staging database is read-only."></textarea>
          <span class="hint">Curated facts every session should know. <button type="button" class="btn small ghost" data-testid="cs-memory-review" onclick={() => { if (ws.currentId) void openMemoryReview(ws.currentId, ws.current?.name ?? 'this workspace'); }}>Review remembered material…</button></span>
        </div>
        <div class="field">
          <label for="cs-decisions">Decisions</label>
          <textarea dir="auto" id="cs-decisions" class="input" rows={3} bind:value={cfg.decisions_md} maxlength="32000" placeholder="Use Postgres, not MySQL — the team already runs it."></textarea>
          <span class="hint">Agreed decisions and their reasons.</span>
        </div>
        <div class="grid2">
          <div class="field">
            <label for="cs-references">References</label>
            <textarea dir="ltr" id="cs-references" class="input mono" rows={3} bind:value={references} spellcheck="false" placeholder="docs/architecture.md"></textarea>
            <span class="hint">Documents, Vault notes or repositories — one per line. Shared as text; listing a path does not read its contents.</span>
          </div>
          <div class="field">
            <label for="cs-artifacts">Artifacts</label>
            <textarea dir="ltr" id="cs-artifacts" class="input mono" rows={3} bind:value={artifacts} spellcheck="false" placeholder="https://example.com/design-doc"></textarea>
            <span class="hint">Links or paths to outputs — one per line.</span>
          </div>
        </div>
      </SettingsGroup>

      <SettingsGroup title="Also include">
        <SettingToggle
          label="Inline the workspace MEMORY.md"
          hint="Adds the workspace’s MEMORY.md file to the context, not just the curated memory above."
          checked={cfg.include_memory}
          onchange={(v) => { if (cfg) cfg.include_memory = v; }}
        />
        <SettingToggle
          label="Inject a repo map (tree-sitter)"
          hint="A map of the repo’s most-referenced symbols (tree-sitter + PageRank), so agents find their way faster."
          checked={!!cfg.include_repo_map}
          testid="context-repomap"
          onchange={(v) => { if (cfg) cfg.include_repo_map = v; }}
        />
      </SettingsGroup>

      <SettingsGroup title="Share workspace text in Threads" testid="context-thread-sharing">
        <div class="field">
          <span class="hint">This setting applies to everyone in the workspace. Each selected provider gets the saved text with the first message after a new conversation, fresh start or provider switch. Slash commands, files and automatic memories are excluded.</span>
          <details>
            <summary>Review text to share</summary>
            {#each sharedText(cfg) as [label, text] (label)}
              <p class="context-label">{label}</p>
              <p class="context-value" dir="auto">{text}</p>
            {:else}
              <p class="hint">This workspace has no saved or draft text to share yet.</p>
            {/each}
          </details>
        </div>
        {#each threadProviders as [provider, name] (provider)}
          <SettingToggle
            label={`Share with ${name}`}
            checked={!!cfg.thread_context_providers?.includes(provider)}
            testid={`context-thread-${provider}`}
            onchange={(v) => setThreadContext(provider, v)}
          />
        {/each}
        {#snippet footer()}
          <p class="card-info dim">Save to apply changes. Turning sharing off leaves past messages in the provider’s history.</p>
        {/snippet}
      </SettingsGroup>
    </fieldset>

    <!-- Materialize -->
    <SettingsGroup title="Materialize now">
      <div class="actions">
        {#each providers as p (p)}
          <button
            class="btn small"
            disabled={!canMaterialize || materializing !== null}
            title={canMaterialize ? `Write ${p}'s context files now` : 'Workspace editors and admins can materialize'}
            onclick={() => materialize(p)}
          >
            {materializing === p ? 'Materializing…' : `Materialize ${p}`}
          </button>
        {/each}
        {#if providers.length === 0}
          <span class="dim">No enabled agent supports context files.</span>
        {/if}
      </div>
      {#snippet footer()}
        <p class="card-info dim">Write the saved workspace context to Otto’s files now. Otto normally writes them when a session starts, and running conversations keep their current context.</p>
      {/snippet}
    </SettingsGroup>

    <!-- Preview (dry-run) -->
    {#if providers.length > 0 && wsId}
      <SettingsGroup title="Preview">
        <div class="field preview-prov">
          <label for="cs-preview-prov">Preview for</label>
          <select id="cs-preview-prov" class="input" bind:value={previewProvider}>
            {#each providers as p (p)}
              <option value={p}>{p}</option>
            {/each}
          </select>
        </div>
        <div class="preview-box">
          <ContextPreview
            {wsId}
            provider={previewProvider}
            overrides={buildPreviewOverrides(cfg)}
          />
        </div>
        {#snippet footer()}
          <p class="card-info dim">Preview the skill files, soul, instructions and runtime hooks for the current draft.</p>
        {/snippet}
      </SettingsGroup>
    {/if}

    <ContextDiagnostics
      wsId={wsId}
      {editing}
      {previewProvider}
      {providers}
      materializeProviders={MATERIALIZE_PROVIDERS}
      {contextWindowTokens}
      {responseHeadroomTokens}
      refreshSeq={diagRefreshSeq}
      bind:compareWithProvider
      bind:minUserRequestTokens
    />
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
  .meta {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0 0 12px;
    min-width: 0;
    max-width: var(--settings-col);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .meta > :global(svg) {
    flex-shrink: 0;
  }
  .meta .path {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    direction: ltr;
  }
  .form-note {
    margin: 0 0 12px;
    font-size: var(--fs-s);
  }
  .form-note.unsaved {
    color: var(--warning);
  }
  .readonly {
    margin: 0 0 12px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .save-err {
    max-width: var(--settings-col);
    margin: 0 0 12px;
    padding: 10px 12px;
    border: 1px solid color-mix(in srgb, var(--danger) 35%, transparent);
    border-radius: var(--radius-m);
    background: var(--danger-soft);
    font-size: var(--fs-s);
  }
  .save-err p {
    margin: 0 0 6px;
  }
  .cs-form {
    margin: 0 0 16px;
    padding: 0;
    border: 0;
    min-width: 0;
  }
  .sr-only {
    position: absolute;
    width: 1px;
    height: 1px;
    overflow: hidden;
    clip: rect(0 0 0 0);
    white-space: nowrap;
  }
  .field {
    margin: 0;
  }
  .grid2 {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 12px;
  }
  .lbl {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .skill-row {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
    font-size: var(--fs-s);
  }
  .skill-row input {
    flex-shrink: 0;
  }
  .skill-grid {
    display: flex;
    flex-direction: column;
    gap: 6px;
    margin: 4px 0 2px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    max-height: 280px;
    overflow: auto;
  }
  .skill-name {
    flex-shrink: 0;
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .skill-desc {
    font-size: var(--fs-xs);
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  summary {
    cursor: pointer;
    font-size: var(--fs-s);
    color: var(--accent-text);
  }
  .context-label {
    margin-block: var(--sp-3) var(--sp-1);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
  .context-value {
    margin: 0;
    font-size: var(--fs-s);
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  textarea {
    resize: vertical;
    line-height: 1.5;
    font-size: var(--fs-s);
  }
  .soul {
    max-width: 320px;
  }
  .actions {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .card-info {
    margin: 0;
    font-size: var(--fs-s);
    max-width: var(--settings-col);
  }
  .dim {
    color: var(--text-dim);
  }
  .preview-prov {
    max-inline-size: 200px;
  }
  .preview-box {
    min-inline-size: 0;
    overflow-x: auto;
  }
  @media (max-width: 640px) {
    .grid2 {
      grid-template-columns: 1fr;
    }
  }
</style>
