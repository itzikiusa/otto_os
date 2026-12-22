<script lang="ts">
  // First-run coach: a guided checklist shown on the Agents page when the
  // workspace has no agent sessions yet. It walks a fresh user from "just
  // finished setup" to "first agent running" by (1) confirming an agent CLI is
  // installed, (2) ensuring a workspace exists, (3) optionally installing a
  // couple of recommended bundled skills, and (4) launching a first session
  // seeded with a friendly starter prompt. Every step reuses an existing API —
  // no new backend is invented here. Dismissable; the dismissal is remembered
  // per-machine so it doesn't nag after the user has found their footing.
  import { onDestroy, tick } from 'svelte';
  import { contextApi } from '../../lib/api/context';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { announceShown } from '../../lib/announce.svelte';
  import { toastError, workspaceCreationScope } from '../../lib/toastError';
  import type { BundledSkill } from '../../lib/api/types';
  import { auth } from '../../lib/stores/auth.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import FolderPicker from '../../lib/components/LazyFolderPicker.svelte';
  import { api } from '../../lib/api/client';
  import { checkFolder } from '../../lib/folderCheck';
  import { agentProviders as registryAgentProviders, harnessLabel, providerReadiness } from '../../lib/providers';

  interface Props {
    /** Called when the user dismisses the coach (falls back to the bare empty state). */
    ondismiss: (explicit?: boolean) => void;
    oncreating: (busy: boolean) => void;
  }
  let { ondismiss, oncreating }: Props = $props();

  // --- Step 1: agent CLIs ----------------------------------------------------
  // `providers` is the STATIC provider registry — it always lists claude/codex/agy
  // regardless of what's installed, so it can't gate the launch. Real detection
  // lives in /meta.tools: a coding agent is usable only when its tool is `found`.
  const agentProviders = $derived(registryAgentProviders());
  // Use the same registry and readiness model as New Session and Handover.
  const agentTools = $derived(
    agentProviders.map((name) => ({ name, found: providerReadiness(name).available, checked: providerReadiness(name).checked, version: providerReadiness(name).version })),
  );
  // The gate: at least one agent CLI is actually installed on PATH.
  const hasAgentCli = $derived(agentTools.some((t) => t.found));
  // The provider names whose CLI is actually present.
  const foundProviders = $derived(agentTools.filter((t) => t.found).map((t) => t.name));
  let destroyed = false;
  onDestroy(() => { destroyed = true; });
  let checkingProviders = $state(false);
  let providerCheckFailed = $state(false);

  async function recheckProviders(): Promise<void> {
    if (checkingProviders) return;
    checkingProviders = true;
    providerCheckFailed = false;
    try {
      const ok = await auth.refreshMeta();
      if (!destroyed) providerCheckFailed = !ok;
    } finally {
      if (!destroyed) checkingProviders = false;
    }
  }

  // --- Step 2: workspace -----------------------------------------------------
  const hasWorkspace = $derived(ws.workspaces.length > 0 && ws.current !== null);
  let wsName = $state('');
  // Empty (not `~/`): the home folder must not be one click from becoming the
  // workspace root. Typed paths are checked like onboarding's (folderCheck).
  let wsPath = $state('');
  let pathError = $state('');
  let wsBusy = $state(false);
  let pickerOpen = $state(false);
  // Suggest a name from the trailing path segment until the user types one.
  let wsNameTouched = $state(false);
  $effect(() => {
    if (wsNameTouched) return;
    const seg = wsPath.replace(/\/+$/, '').split('/').pop() ?? '';
    if (seg !== '' && seg !== '~') wsName = seg;
  });
  const canCreateWs = $derived(wsName.trim() !== '' && wsPath.trim() !== '' && !wsBusy);

  let startButton: HTMLButtonElement | undefined = $state();
  async function createWorkspace(event: MouseEvent): Promise<void> {
    if (!canCreateWs) return;
    // The successful form disappears. Only advance keyboard focus if the
    // user did not move to another control during folder validation.
    let advance = event.detail === 0 && document.activeElement === event.currentTarget;
    const moved = () => { advance = false; };
    if (advance) document.addEventListener('focusin', moved, { once: true });
    wsBusy = true;
    const owner = auth.me?.id;
    let scope: string | undefined;
    pathError = '';
    try {
      const check = await checkFolder(wsPath, (url) => api.get(url));
      if (!check.ok) {
        pathError = check.message;
        return;
      }
      wsPath = check.path;
      scope = workspaceCreationScope(owner, wsPath);
      oncreating(true);
      const w = await ws.createWorkspace(wsName, wsPath);
      toasts.resolveErrors(scope);
      await tick();
      if (advance && document.activeElement === document.body && !startButton?.disabled) startButton?.focus();
      // The inline status already announces readiness. A toast covers Start on phones.
      if (!viewport.isPhone) toasts.success('Workspace created', w.name);
    } catch (e) {
      toastError('Couldn’t create workspace', e, scope);
    } finally {
      document.removeEventListener('focusin', moved);
      oncreating(false);
      wsBusy = false;
    }
  }

  // --- Step 3: recommended skills (optional) ---------------------------------
  // A short, opinionated set of bundled skills that pay off on a first run.
  // We only surface the ones Otto actually ships (matched against /library/bundled),
  // so the list never advertises a skill that isn't installable.
  const RECOMMENDED = ['grill', 'correctness-review', 'security-review', 'insights'];
  let bundled: BundledSkill[] = $state.raw([]);
  let skillsLoaded = $state(false);
  let skillsLoading = $state(false);
  let skillsError = $state<string | null>(null);
  let skillBusy: Set<string> = $state(new Set());
  const recommendedSkills = $derived(
    RECOMMENDED.map((n) => bundled.find((b) => b.name === n)).filter(
      (b): b is BundledSkill => b !== undefined,
    ),
  );

  $effect(() => {
    if (skillsLoaded || skillsLoading || !auth.isRoot) return;
    void loadSkills();
  });

  async function loadSkills(): Promise<void> {
    if (skillsLoading) return;
    skillsLoading = true;
    skillsError = null;
    try {
      const list = await contextApi.listBundled();
      if (destroyed) return;
      bundled = list;
    } catch (e) {
      if (destroyed) return;
      // Optional setup must stay recoverable without blocking the first agent.
      skillsError = loadErrorText(e);
    } finally {
      if (!destroyed) {
        skillsLoaded = true;
        skillsLoading = false;
      }
    }
  }

  function setSkillBusy(name: string, on: boolean): void {
    const next = new Set(skillBusy);
    if (on) next.add(name);
    else next.delete(name);
    skillBusy = next;
  }

  async function installSkill(s: BundledSkill): Promise<void> {
    if (installingAll || skillBusy.has(s.name)) return;
    setSkillBusy(s.name, true);
    try {
      await contextApi.installBundled(s.name);
      if (destroyed) return;
      toasts.success('Skill installed', s.name);
      await loadSkills();
    } catch (e) {
      if (!destroyed) toastError('Couldn’t install the skill', e);
    } finally {
      if (!destroyed) setSkillBusy(s.name, false);
    }
  }
  const missingSkills = $derived(
    recommendedSkills.filter((s) => s.state !== 'up_to_date' && s.state !== 'ahead'),
  );
  let installingAll = $state(false);
  async function installAllSkills(): Promise<void> {
    const targets = [...missingSkills];
    if (installingAll || targets.length === 0) return;
    installingAll = true;
    let installed = 0;
    try {
      for (const s of targets) {
        if (destroyed) return;
        setSkillBusy(s.name, true);
        try {
          await contextApi.installBundled(s.name);
          installed++;
        } finally {
          if (!destroyed) setSkillBusy(s.name, false);
        }
      }
      if (destroyed) return;
      toasts.success('Skills installed', `${installed} recommended skills installed.`);
      await loadSkills();
    } catch (e) {
      if (!destroyed) toastError('Couldn’t install all skills', e);
    } finally {
      if (!destroyed) installingAll = false;
    }
  }

  // --- Step 4: launch first session ------------------------------------------
  const STARTER_PROMPT =
    'You are starting fresh in this repository. Give me a short, friendly orientation: ' +
    "summarise what this project is, the main folders, and how to build/run/test it. " +
    "Then suggest 3 small first tasks I could ask you to do. Keep it concise.";

  let launchBusy = $state(false);
  let pickedProvider = $state<string | null>(null);

  const launchProvider = $derived.by(() => {
    if (pickedProvider && foundProviders.includes(pickedProvider)) return pickedProvider;
    const def = auth.meta?.default_provider;
    if (def && foundProviders.includes(def)) return def;
    if (foundProviders.includes('claude')) return 'claude';
    if (foundProviders.length > 0) return foundProviders[0];
    return agentProviders.includes('claude') ? 'claude' : (agentProviders[0] ?? '');
  });

  async function launchFirstSession(): Promise<void> {
    if (launchBusy || !hasWorkspace || !hasAgentCli) return;
    launchBusy = true;
    try {
      // The daemon delivers the starter prompt once the CLI is actually ready
      // (cold start, trust dialog) — a fixed client timer used to race it and
      // drop the prompt (A6). `route` → addSession → navigateToSession.
      await ws.openSessionWithPrompt(
        {
          provider: launchProvider,
          title: 'First session',
          cwd: ws.current?.root_path ?? null,
          prompt: STARTER_PROMPT,
          meta: { source: 'onboarding' },
        },
        { route: true },
      );
      // The opened session usually replaces this coach first: still remember it.
      remember();
      if (!destroyed) ondismiss();
    } catch (e) {
      if (!destroyed) toastError('Couldn’t start session', e);
    } finally {
      if (!destroyed) launchBusy = false;
    }
  }

  // Persist dismissal so the coach doesn't reappear on every empty Agents view.
  const LS_DISMISSED = 'otto_firstrun_dismissed';
  function remember(): void {
    try {
      localStorage.setItem(LS_DISMISSED, '1');
    } catch {
      /* private mode — coach just shows again next time */
    }
  }
  function dismiss(): void {
    remember();
    ondismiss(true);
  }
</script>

<div class="coach-wrap">
  <div class="coach card">
    <button class="coach-close" title="Dismiss the getting-started guide" aria-label="Dismiss the getting-started guide" onclick={dismiss}>Dismiss</button>

    <div class="coach-head">
      <div class="coach-mark"><Icon name="zap" size={24} /></div>
      <div>
        <h2>Let’s launch your first agent</h2>
        <p>A few quick checks, then Otto starts a coding agent in your workspace.</p>
      </div>
    </div>

    <!-- Step 1: agent CLI -->
    <div class="step" class:ok={hasAgentCli}>
      <span class="step-mark" class:ok={hasAgentCli}>
        {#if hasAgentCli}<Icon name="check" size={12} />{:else}<span class="num">1</span>{/if}
      </span>
      <div class="step-body">
        <div class="step-title">{hasAgentCli ? 'Agent CLI detected' : 'Install an agent CLI'}</div>
        {#if hasAgentCli}
          <div class="tool-chips">
            {#each agentTools as t (t.name)}
              <Badge tone={t.found && t.checked ? 'ok' : 'neutral'} title={providerReadiness(t.name).message}>
                <Icon name={!t.checked ? 'clock' : t.found ? 'check' : 'x'} size={12} />
                {t.name}{!t.checked ? ' · not checked yet' : t.found && t.version ? ` ${t.version}` : ''}
              </Badge>
            {/each}
            {#if agentTools.length === 0}
              <Badge tone="ok" label={agentProviders.join(', ')} />
            {/if}
          </div>
        {:else}
          <div class="step-hint">
            No coding-agent CLI found on your <span class="mono">PATH</span>. After installing one, choose <strong>Re-check</strong>.
            <ul class="install-list">
              <li class="install-row">
                <strong>Claude Code</strong> —
                <span class="mono">npm i -g @anthropic-ai/claude-code</span>
                <button type="button" class="icon-btn" aria-label="Copy Claude Code install command" title="Copy command" onclick={() => void copyWithToast('npm i -g @anthropic-ai/claude-code', 'install command')}><Icon name="copy" size={12} /></button>
              </li>
              <li class="install-row">
                <strong>Codex</strong> —
                <span class="mono">npm i -g @openai/codex</span>
                <button type="button" class="icon-btn" aria-label="Copy Codex install command" title="Copy command" onclick={() => void copyWithToast('npm i -g @openai/codex', 'install command')}><Icon name="copy" size={12} /></button>
              </li>
            </ul>
            <button class="btn small" disabled={checkingProviders} onclick={recheckProviders}>
              <Icon name="refresh" size={12} /> {checkingProviders ? 'Checking…' : 'Re-check'}
            </button>
            {#if providerCheckFailed}
              <p use:announceShown={{ text: 'Couldn’t check agent CLIs. Try again.', assertive: true }}>Couldn’t check agent CLIs. Try again.</p>
            {/if}
          </div>
        {/if}
      </div>
    </div>

    <!-- Step 2: workspace -->
    <div class="step" class:ok={hasWorkspace}>
      <span class="step-mark" class:ok={hasWorkspace}>
        {#if hasWorkspace}<Icon name="check" size={12} />{:else}<span class="num">2</span>{/if}
      </span>
      <div class="step-body">
        <div class="step-title" aria-live="polite">{hasWorkspace ? 'Workspace ready' : 'Set up a workspace'}</div>
        {#if hasWorkspace}
          <div class="step-hint">
            <span class="mono">{ws.current?.name}</span>
            <span class="dim mono">· {ws.current?.root_path}</span>
          </div>
        {:else}
          <div class="step-hint">A workspace maps to a project directory. Sessions run inside it.</div>
          <div class="ws-form">
            <label for="frc-name">Workspace name</label>
            <input id="frc-name" dir="auto" class="input" bind:value={wsName} oninput={() => (wsNameTouched = true)} placeholder="my-project" />
            <label for="frc-folder">Workspace folder</label>
            <div class="path-row">
              <input
                class="input mono path-input"
                id="frc-folder"
                dir="ltr"
                bind:value={wsPath}
                oninput={() => (pathError = '')}
                aria-invalid={pathError !== ''}
                aria-describedby="frc-path-err"
                spellcheck="false"
                placeholder="~/app"
              />
              <button class="btn" type="button" onclick={() => (pickerOpen = true)}>Browse…</button>
            </div>
            <span id="frc-path-err" class="path-err" role="status">{pathError}</span>
            <button class="btn small primary ws-create" disabled={!canCreateWs} onclick={createWorkspace}>
              {wsBusy ? 'Creating…' : 'Create workspace'}
            </button>
          </div>
        {/if}
      </div>
    </div>

    <!-- Step 3: recommended skills (optional) -->
    {#if auth.isRoot && (!skillsLoaded || skillsError || recommendedSkills.length > 0)}
      <div class="step optional">
        <span class="step-mark"><span class="num">3</span></span>
        <div class="step-body">
          <div class="step-title">
            Recommended skills <span class="opt-tag">optional</span>
            {#if missingSkills.length >= 2}
              <button type="button" class="btn small ghost" disabled={installingAll} onclick={() => void installAllSkills()}>{installingAll ? 'Installing…' : 'Install all'}</button>
            {/if}
          </div>
          <div class="step-hint">
            Drop-in expertise your agents can use — code review and usage insights. Install now or
            later from <button class="link" onclick={() => router.go('skills-eval/bundled')}>Skills Lab → Bundled</button>.
          </div>
          <LoadState variant="compact" what="recommended skills" loading={skillsLoading} error={skillsError} empty={recommendedSkills.length === 0} onretry={loadSkills}>
          <div class="skill-rows">
            {#each recommendedSkills as s (s.name)}
              {@const installed = s.state === 'up_to_date' || s.state === 'ahead'}
              <div class="skill-row">
                <div class="skill-meta">
                  <span class="mono skill-name">{s.name}</span>
                  {#if s.description}<span class="skill-desc">{s.description}</span>{/if}
                </div>
                {#if installed}
                  <Badge tone="ok"><Icon name="check" size={12} /> Installed</Badge>
                {:else}
                  <button class="btn small" disabled={skillBusy.has(s.name)} onclick={() => installSkill(s)}>
                    {skillBusy.has(s.name) ? 'Installing…' : s.state === 'update_available' ? 'Update' : 'Install'}
                  </button>
                {/if}
              </div>
            {/each}
          </div>
          </LoadState>
        </div>
      </div>
    {/if}

    <!-- Step 4: launch -->
    <div class="coach-launch">
      {#if foundProviders.length > 1}
        <div class="segmented" role="group" aria-label="Choose agent CLI">
          {#each foundProviders as p (p)}
            <button type="button" class:active={launchProvider === p} aria-pressed={launchProvider === p} onclick={() => (pickedProvider = p)}>
              <span class="choice-mark"><Icon name="check" size={12} /></span>{harnessLabel(p)}
            </button>
          {/each}
        </div>
      {/if}
      <button
        class="btn primary launch-btn"
        bind:this={startButton}
        disabled={!hasAgentCli || !hasWorkspace || launchBusy}
        onclick={launchFirstSession}
      >
        <Icon name="play" size={13} />
        {launchBusy ? 'Starting…' : 'Start your first agent'}
      </button>
      <p class="launch-hint">
        Opens a <span class="mono">{launchProvider || 'claude'}</span> session and asks it to orient
        you in the project.
      </p>
    </div>
  </div>
</div>

{#if pickerOpen}
  <FolderPicker
    title="Choose project directory"
    start={wsPath || '~'}
    onpick={(p) => {
      wsPath = p;
      pathError = '';
      pickerOpen = false;
    }}
    onclose={() => (pickerOpen = false)}
  />
{/if}

<style>
  .coach-wrap {
    height: 100%;
    display: grid;
    grid-template-columns: minmax(0, 1fr);
    place-items: safe center;
    overflow: auto;
    padding: 24px;
  }
  .coach {
    position: relative;
    width: 480px;
    max-width: 100%;
    min-width: 0;
    overflow-wrap: anywhere;
    padding: 22px 24px 24px;
  }
  .coach-close {
    position: absolute;
    top: 12px;
    inset-inline-end: 12px;
    background: none;
    border: none;
    cursor: pointer;
    color: var(--text-dim);
    padding: var(--sp-2);
    font-size: var(--fs-s);
    border-radius: var(--radius-s);
    line-height: 1;
  }
  .coach-close:hover {
    color: var(--text);
    background: var(--hover);
  }
  .coach-head {
    display: flex;
    padding-inline-end: 60px;
    gap: 12px;
    align-items: flex-start;
    margin-bottom: 18px;
  }
  .coach-mark {
    flex-shrink: 0;
    width: 40px;
    height: 40px;
    border-radius: var(--radius-l);
    display: grid;
    place-items: center;
    color: var(--accent-text);
    background: var(--accent-soft);
  }
  .coach-head > div:last-child {
    min-width: 0;
  }
  .coach-head h2 {
    margin: 0 0 2px;
    font-size: var(--fs-l);
  }
  .coach-head p {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
  }

  .step {
    display: flex;
    gap: 10px;
    padding: 12px 0;
    border-top: 1px solid var(--border);
  }
  .step-mark {
    flex-shrink: 0;
    width: 22px;
    height: 22px;
    border-radius: 50%;
    display: grid;
    place-items: center;
    background: var(--surface-2);
    border: 1px solid var(--border);
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .step-mark.ok {
    background: color-mix(in srgb, var(--status-working) 18%, transparent);
    border-color: transparent;
    color: var(--success);
  }
  .step-mark .num {
    font-weight: 600;
  }
  .step-body {
    flex: 1;
    min-width: 0;
  }
  .step-title {
    flex-wrap: wrap;
    font-size: var(--fs-m);
    font-weight: 600;
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .opt-tag {
    font-size: var(--fs-xs);
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: .06em;
    padding: 1px 6px;
    border-radius: 999px;
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .step-hint {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.5;
    margin-top: 2px;
  }
  .install-list {
    margin: 6px 0;
    padding-inline-start: 16px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }

  .tool-chips,
  .skill-rows {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    margin-top: 6px;
  }
  .ws-form {
    display: flex;
    flex-direction: column;
    gap: 8px;
    margin-top: 8px;
  }
  .ws-form label {
    font-size: var(--fs-s);
    font-weight: 500;
  }
  .path-row {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .path-input {
    flex: 1;
    min-width: 0;
  }
  .ws-create {
    align-self: flex-start;
  }

  .skill-rows {
    flex-direction: column;
    gap: 6px;
  }
  .skill-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
  }
  .install-row {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 6px;
  }
  .skill-meta {
    display: flex;
    flex-direction: column;
    min-width: 0;
    flex: 1;
  }
  .skill-name {
    font-size: var(--fs-s);
  }
  .skill-desc {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }

  .coach-launch {
    margin-top: 16px;
    padding-top: 16px;
    border-top: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
  }
  .coach-launch .segmented {
    max-inline-size: 100%;
    flex-wrap: wrap;
    justify-content: center;
  }
  .coach-launch .segmented button {
    display: inline-flex;
    align-items: center;
    gap: var(--sp-1);
  }
  .choice-mark {
    display: inline-flex;
    color: var(--accent-text);
    visibility: hidden;
  }
  .active .choice-mark {
    visibility: visible;
  }
  .launch-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .launch-hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    text-align: center;
  }

  .mono {
    font-family: var(--font-mono);
  }
  .link {
    background: none;
    border: none;
    padding: 0;
    color: var(--accent-text);
    cursor: pointer;
    font-size: inherit;
  }
  .link:hover {
    text-decoration: underline;
  }
  @media (max-width: 640px) {
    .coach-wrap { padding: var(--sp-5); }
    .coach { padding: var(--sp-6); }
    .coach button {
      min-height: 36px;
    }
    .coach-close {
      min-width: 36px;
      top: 6px;
      inset-inline-end: 6px;
    }
  }
  .path-err {
    font-size: var(--fs-xs);
    color: var(--danger);
  }
  .path-err:empty {
    display: none;
  }
</style>
