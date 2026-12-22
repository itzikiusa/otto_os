<script lang="ts">
  // New work item (#/factory/new, also `#/factory?new=1` with a hand-over):
  // the request, where, which flow and how careful on one side; "How it will
  // run" always beside it, asked from the daemon on every change, with Create
  // at its foot. The form is kept when the person looks something up.
  import { untrack } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import PageHeader from '../../lib/components/PageHeader.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import type { FactoryKind, FlowPreset, SecurityRunConfig } from '../../lib/api/types';
  import * as factoryApi from '../../lib/api/factory';
  import { loadErrorText } from '../../lib/loadError';
  import { factoryDraft } from '../../lib/stores/factoryDraft.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { router } from '../../lib/router.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { factorySettings } from './factorySettings.svelte';
  import { factory } from './factoryStore.svelte';
  import { applyPatch, withoutPath, withPath } from './flowFields';
  import FlowPerformanceGoals from './flows/FlowPerformanceGoals.svelte';
  import SecurityReviewSetup from './flows/SecurityReviewSetup.svelte';
  import { setupSummary } from './flows/securityReview';
  import { threadFlows } from './flows/threadFlowsStore.svelte';
  import Attachments from './setup/Attachments.svelte';
  import BranchPicker from './setup/BranchPicker.svelte';
  import ChipList from './setup/ChipList.svelte';
  import CustomizeModal from './setup/CustomizeModal.svelte';
  import FlowPicker from './setup/FlowPicker.svelte';
  import HowItWillRun from './setup/HowItWillRun.svelte';
  import RepoPicker from './setup/RepoPicker.svelte';
  import Segments from './setup/Segments.svelte';
  import { clearForm, formFor, pickFirstRepo, rememberRepo, takeDraft } from './setup/newItem.svelte';
  import { autonomyOf, configForFlow, createReq, defaultFlowId, depthOf, formDirty, isHttp, previewReq } from './setup/newItemModel';
  import { usePreview } from './setup/preview.svelte';
  import { planFromPreview } from './setup/runPlan';
  import { AUTONOMIES, DEPTHS, KINDS } from './setup/words';

  let { workspaceId, onback, oncreated }: { workspaceId: string; onback: () => void; oncreated: (id: string) => void } = $props();
  const uid = $props.id();
  // The page is keyed by workspace.
  // svelte-ignore state_referenced_locally
  const f = formFor(workspaceId);

  let busy = $state<'start' | 'hold' | null>(null);
  let failure = $state<string | null>(null);
  let customizing = $state(false);
  let settingUp = $state(false);
  let note = $state<string | null>(null);
  let more = $state(untrack(() => f.links.length + f.skills.length > 0 || !!f.instructions));
  let dropping = $state(false);
  let attach = $state<ReturnType<typeof Attachments>>();
  let requestBox = $state<HTMLTextAreaElement>();

  $effect(() => {
    void threadFlows.loadPresets(workspaceId);
    void factorySettings.load(workspaceId);
  });
  // A hand-over fills the form once; otherwise start on a repository.
  $effect(() => {
    const d = factoryDraft.value;
    untrack(() => {
      if (d) {
        factoryDraft.value = null;
        void takeDraft(workspaceId, d).then(() => pickFirstRepo(workspaceId));
        more = !!d.skills?.length;
      } else void pickFirstRepo(workspaceId);
    });
  });
  $effect(() => requestBox?.focus({ preventScroll: true }));

  const settings = $derived(factorySettings.of(workspaceId)?.settings ?? null);
  const presets = $derived(threadFlows.presets);
  const flowId = $derived(f.flowId ?? defaultFlowId(f.kind, settings, presets));
  const flow = $derived(presets.find((p) => p.id === flowId) ?? null);
  const defaultFlow = $derived(presets.find((p) => p.id === defaultFlowId(f.kind, settings, presets)) ?? null);
  const kindLabel = $derived(KINDS.find((k) => k.id === f.kind)?.label ?? f.kind);

  // Ask once the settings are known (or failed): the first answer is the right one.
  const ready = $derived(!!settings || !!factorySettings.error);
  const asked = usePreview(() => workspaceId, () => (ready ? previewReq(f, settings) : null));
  const plan = $derived(asked.preview ? planFromPreview(asked.preview) : null);
  const config = $derived(asked.base ? applyPatch(asked.base.config, f.config) : (asked.preview?.config ?? null));
  const when = $derived(
    !asked.preview ? null
      : asked.preview.starts === 'now' ? { waits: false, text: 'Starts as soon as you create it' }
      : { waits: true, text: asked.preview.queue_reason ?? 'Waits in the queue for a free slot' },
  );
  const waits = $derived(asked.preview?.starts === 'queued');

  const steps = $derived(config?.steps ?? flow?.config.steps ?? []);
  const isSecurity = $derived(steps.some((s) => s.enabled && s.key === 'security_scan'));
  const isPerformance = $derived(steps.some((s) => s.enabled && s.key === 'perf_scan'));
  const replay = $derived(steps.some((s) => s.enabled && s.key === 'record_cases'));

  const problem = $derived(!f.request.trim() ? 'Describe what should change.' : !f.repo ? 'Choose a repository.' : null);

  function setKind(k: FactoryKind): void {
    const was = flowId;
    f.kind = k;
    if (!f.flowId && defaultFlowId(k, settings, presets) !== was) dropFlowEdits(presets.find((p) => p.id === was)?.name);
  }
  function setFlow(id: string | null): void {
    const was = flow;
    f.flowId = id;
    if ((id ?? defaultFlowId(f.kind, settings, presets)) !== was?.id) dropFlowEdits(was?.name);
  }
  function dropFlowEdits(name: string | undefined): void {
    const next = configForFlow(f.config);
    f.config = next.config;
    note = next.dropped ? `Your step changes belonged to ${name ?? 'the other flow'} and were removed.` : null;
  }

  function setPerformance(key: string, value: unknown): void {
    f.config = withPath(f.config, key, value);
  }
  /** The performance launch strip's example: a wide, measured search. */
  function example(): void {
    f.config = { ...f.config, discovery_passes: 5, finding_target: 100, ...(replay ? { speedup_target: 10 } : {}), max_parallel_agents: 6, max_worktrees: 6, verify_fix_rounds: 5, delegate_questions_to_ai: true };
  }

  function paste(e: ClipboardEvent): void {
    const files = [...(e.clipboardData?.files ?? [])];
    if (!files.length) return;
    e.preventDefault();
    void attach?.take(files);
  }
  const hasFiles = (e: DragEvent): boolean => !!e.dataTransfer?.types.includes('Files');
  function drop(e: DragEvent): void {
    if (!hasFiles(e)) return;
    e.preventDefault();
    dropping = false;
    void attach?.take(e.dataTransfer?.files ?? []);
  }

  async function create(start: boolean): Promise<void> {
    if (problem || busy) return;
    busy = start ? 'start' : 'hold';
    failure = null;
    try {
      const d = await factoryApi.createFactoryItem(workspaceId, createReq(f, settings, start));
      factory.put(d);
      if (f.repo) rememberRepo(workspaceId, { ...f.repo, id: d.repo_id ?? f.repo.id, here: !!d.repo_id });
      clearForm(workspaceId);
      oncreated(d.id);
    } catch (e) {
      failure = loadErrorText(e);
    } finally {
      busy = null;
    }
  }
  function savedFlow(p: FlowPreset): void {
    customizing = false;
    f.flowId = p.id;
    f.config = {};
    note = null;
  }
  function onkey(e: KeyboardEvent): void {
    if (e.key === 'Enter' && (e.metaKey || e.ctrlKey) && !customizing && !settingUp) {
      e.preventDefault();
      void create(true);
    }
  }
  /** ⌘Return creates from anywhere in the form; files may be dropped anywhere on it. */
  function wholeForm(el: HTMLElement): { destroy: () => void } {
    const over = (e: DragEvent): void => { if (hasFiles(e)) { e.preventDefault(); dropping = true; } };
    const leave = (e: DragEvent): void => { if (!el.contains(e.relatedTarget as Node | null)) dropping = false; };
    const off = new AbortController();
    const o = { signal: off.signal };
    el.addEventListener('keydown', onkey, o);
    el.addEventListener('dragover', over, o);
    el.addEventListener('dragleave', leave, o);
    el.addEventListener('drop', drop, o);
    return { destroy: () => off.abort() };
  }
  const root = $derived(ws.workspaces.find((w) => w.id === workspaceId)?.root_path ?? '');
</script>

<PageHeader title="New work item" crumbs={viewport.isPhone ? [] : [{ label: 'Factory', onclick: onback }]}
  more={() => [{ label: 'Clear the form', icon: 'trash', disabled: !formDirty(f), action: () => { clearForm(workspaceId); note = null; toasts.info('Form cleared'); } }]} />
<PageBody fill padded={false}>
  <form class="ni" class:dropping aria-label="New work item" data-testid="factory-new-form" onsubmit={(e) => e.preventDefault()} use:wholeForm>
    <div class="ni-form">
      <div class="field">
        <label for="{uid}-r">What should change?</label>
        <textarea id="{uid}-r" bind:this={requestBox} class="input grow" style:--min-rows={6} style:--max-rows={18} dir="auto" placeholder="Describe the change in your own words. What is wrong or missing, and how will you know it is done?" bind:value={f.request} onpaste={paste} disabled={!!busy}></textarea>
      </div>
      <Attachments bind:this={attach} bind:files={f.attachments} disabled={!!busy} />

      <div class="ni-two">
        <div class="field">
          <span class="field-label">Repository</span>
          <RepoPicker {workspaceId} value={f.repo} start={root} disabled={!!busy} onchange={(r) => { f.repo = r; f.base = ''; }} />
        </div>
        <div class="field">
          <span class="field-label">Base branch</span>
          <BranchPicker repoId={f.repo?.id ?? null} value={f.base} fallback={settings?.base_branch ?? 'The current branch'} disabled={!!busy || !f.repo} onchange={(b) => (f.base = b)} />
        </div>
      </div>

      <Segments label="Kind" options={KINDS} value={f.kind} disabled={!!busy} testid="factory-kind" onchange={setKind} />

      <div class="field">
        <span class="field-label">Flow</span>
        <FlowPicker {presets} loading={threadFlows.presetsLoading} error={threadFlows.presetsError} onretry={() => void threadFlows.loadPresets(workspaceId, true)}
          value={f.flowId} {defaultFlow} defaultLabel="Default for {kindLabel}" disabled={!!busy} onchange={setFlow} onnew={() => router.go('factory/flows/new')} />
        {#if note}<span class="hint" use:announceShown={note}>{note}</span>{/if}
      </div>

      {#if isSecurity}
        <div class="ni-card" data-testid="factory-security">
          <div><h2>Security set-up</h2><p>{setupSummary(config?.security)}</p></div>
          <button type="button" class="btn small" disabled={!!busy} onclick={() => (settingUp = true)}>Set up…</button>
        </div>
      {/if}
      {#if isPerformance && config}
        <div class="ni-card column" data-testid="factory-performance">
          <div class="ni-cardhead"><h2>Performance goals</h2><button type="button" class="btn small ghost" disabled={!!busy} title="5 passes, 100 candidates, 6 agents, 5 verify rounds" onclick={example}>Use a wide search</button></div>
          <FlowPerformanceGoals values={config} {replay} attempts onedit={setPerformance} />
        </div>
      {/if}

      <Segments label="Depth" options={DEPTHS} value={depthOf(f, settings)} disabled={!!busy} testid="factory-depth" onchange={(d) => (f.depth = d)} />
      <div class="field">
        <label for="{uid}-a">Autonomy</label>
        <select id="{uid}-a" class="input ni-select" value={autonomyOf(f, settings)} disabled={!!busy} data-testid="factory-autonomy" onchange={(e) => (f.autonomy = e.currentTarget.value as typeof f.autonomy)}>
          {#each AUTONOMIES as a (a.id)}<option value={a.id}>{a.label}</option>{/each}
        </select>
        <span class="hint">{AUTONOMIES.find((a) => a.id === autonomyOf(f, settings))?.hint}</span>
      </div>

      <details class="ni-more" bind:open={more}>
        <summary>More: links, skills and instructions</summary>
        <div class="field"><span class="field-label">Links</span>
          <ChipList values={f.links} label="Links" placeholder="Paste a link to a ticket, a design or a dashboard" splitOn={/\s+/} check={(v) => (isHttp(v) ? null : 'A link starts with https:// or http://.')} disabled={!!busy} testid="factory-links" onchange={(v) => (f.links = v)} /></div>
        <div class="field"><span class="field-label">Skills</span>
          <ChipList values={f.skills} label="Skills" placeholder="Type a skill name and press Return" disabled={!!busy} testid="factory-skills" onchange={(v) => (f.skills = v)} />
          <span class="hint">Added to the flow’s own skills.</span></div>
        <div class="field"><label for="{uid}-i">Instructions for every agent</label>
          <textarea id="{uid}-i" class="input grow" style:--min-rows={4} dir="auto" placeholder="Commands to run, things to leave alone" bind:value={f.instructions} disabled={!!busy}></textarea></div>
      </details>
    </div>

    <aside class="ni-plan" aria-label="How it will run">
      <HowItWillRun {plan} {when} loading={asked.loading || !ready} error={asked.error} onretry={asked.retry} patch={f.config} {config} base={asked.base?.config ?? null}
        onreset={(p) => (f.config = withoutPath(f.config, p))} oncustomize={() => (customizing = true)}>
        {#snippet footer()}
          {#if failure}<Notice tone="danger" title="Couldn’t create the work item." ondismiss={() => (failure = null)}>{failure}</Notice>{/if}
          <div class="ni-actions">
            <button type="button" class="btn" disabled={!!problem || !!busy} title={problem ?? 'Adds it to the queue; you start it when you want'} data-testid="factory-create-hold" onclick={() => void create(false)}>{busy === 'hold' ? 'Creating…' : 'Create without starting'}</button>
            <button type="button" class="btn primary" disabled={!!problem || !!busy} title={problem ?? undefined} aria-keyshortcuts="Meta+Enter" data-testid="factory-create" onclick={() => void create(true)}>{busy === 'start' ? 'Creating…' : waits ? 'Create and queue' : 'Create and start'}</button>
          </div>
          {#if problem}<p class="ni-problem">{problem}</p>{/if}
        {/snippet}
      </HowItWillRun>
    </aside>
  </form>
</PageBody>

{#if customizing && asked.base}
  <CustomizeModal {workspaceId} flowName={asked.preview?.flow.name ?? 'the flow'} preset={flow} base={asked.base.config} patch={f.config}
    onclose={() => (customizing = false)} ondone={(p) => { f.config = p; customizing = false; }} onsaved={savedFlow} />
{/if}
{#if settingUp}
  <SecurityReviewSetup {workspaceId} doneLabel="Use this set-up" onclose={() => (settingUp = false)} onstart={(cfg: SecurityRunConfig) => { f.config = { ...f.config, security: cfg }; settingUp = false; }} />
{/if}

<style>
  .ni {
    flex: 1;
    min-block-size: 0;
    block-size: 100%;
    display: grid;
    grid-template-columns: minmax(0, 1fr) clamp(340px, 38%, 460px);
    grid-template-rows: minmax(0, 1fr);
  }
  .ni.dropping .ni-form {
    box-shadow: inset 0 0 0 2px var(--accent-text);
  }
  .ni-form {
    min-block-size: 0;
    overflow-y: auto;
    padding: var(--sp-7) var(--sp-8) var(--sp-9);
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
  }
  .ni-form > :global(*) {
    inline-size: 100%;
    max-inline-size: 760px;
    margin-inline: auto;
    margin-block: 0;
    flex: none;
  }
  .ni-form :global(.field) {
    margin-block-end: 0;
    min-inline-size: 0;
  }
  .ni-form :global(.field > label),
  .ni-form :global(.field > .field-label) {
    font-size: var(--fs-m);
    color: var(--text);
  }
  .ni-form :global(.hint) {
    font-size: var(--fs-s);
  }
  .ni-form textarea {
    font-size: var(--fs-m);
  }
  .ni-two {
    display: grid;
    grid-template-columns: minmax(0, 1.7fr) minmax(0, 1fr);
    gap: var(--sp-6);
    align-items: start;
  }
  .ni-two :global(.pb),
  .ni-two :global(input.input) {
    min-block-size: 44px;
  }
  .ni-select {
    max-inline-size: 320px;
    block-size: 30px;
  }
  .ni-card {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-6);
    padding: var(--sp-5) var(--sp-6);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .ni-card.column {
    flex-direction: column;
    align-items: stretch;
    gap: var(--sp-4);
  }
  .ni-cardhead {
    display: flex;
    align-items: center;
    justify-content: space-between;
  }
  .ni-card h2 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .ni-card p {
    margin: var(--sp-1) 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .ni-more summary {
    font-size: var(--fs-m);
    font-weight: 500;
    cursor: pointer;
  }
  .ni-more[open] {
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
  }
  .ni-more .field {
    margin-block-start: var(--sp-5);
  }
  .ni-plan {
    min-block-size: 0;
    display: flex;
    flex-direction: column;
    border-inline-start: 1px solid var(--separator);
    background: var(--surface);
  }
  .ni-plan > :global(.hw) {
    flex: 1;
  }
  .ni-actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: var(--sp-4);
  }
  .ni-problem {
    margin: var(--sp-3) 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    text-align: end;
  }
  @media (max-width: 1024px) {
    .ni :global(.input) {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
  /* Too narrow for two columns: one page that scrolls, Create stays at the bottom edge. */
  @media (max-width: 1024px) {
    .ni {
      display: block;
      overflow-y: auto;
    }
    .ni-form {
      overflow: visible;
      padding: var(--sp-6);
    }
    /* Their boxes go away, so the actions stick to the page's own edge. */
    .ni-plan,
    .ni-plan > :global(.hw) {
      display: contents;
    }
    .ni-plan :global(.hw > header) {
      border-block-start: 1px solid var(--separator);
    }
    .ni-plan :global(.hw > footer) {
      position: sticky;
      inset-block-end: 0;
      background: var(--surface);
      z-index: var(--z-sticky);
    }
  }
  @media (max-width: 640px) {
    .ni-two {
      grid-template-columns: minmax(0, 1fr);
    }
    .ni-actions :global(.btn) {
      flex: 1 1 auto;
      min-block-size: 44px;
    }
  }
</style>
