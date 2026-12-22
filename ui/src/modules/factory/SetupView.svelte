<script lang="ts">
  // An item's Setup: the flow, the models, the limits and what was changed
  // for it. Editable until it has a run (each change is saved at once: while
  // it waits, and after a start that failed); fixed, and read from the run itself, after it started.
  import * as factoryApi from '../../lib/api/factory';
  import type { FactoryAutonomy, FactoryConfigPatch, FactoryDepth, FactoryItemDetail, FactoryPatchReq, FactoryPreviewReq } from '../../lib/api/types';
  import Notice from '../../lib/components/Notice.svelte';
  import { shortenHomePath } from '../../lib/homePath';
  import { formatBytes } from '../../lib/metric-format';
  import { loadErrorText } from '../../lib/loadError';
  import { openExternal } from '../../lib/external';
  import { READ_ONLY } from './factoryAccess';
  import { factorySettings } from './factorySettings.svelte';
  import { factory } from './factoryStore.svelte';
  import { AUTONOMY_LABEL, DEPTH_LABEL } from './factoryModel';
  import { applyPatch, diffConfig, patchFromChanges, withoutPath, withPath } from './flowFields';
  import { roleLabel } from './flows/flowProviders';
  import { threadFlows } from './flows/threadFlowsStore.svelte';
  import ChipList from './setup/ChipList.svelte';
  import SkillsField from './setup/SkillsField.svelte';
  import CustomizeModal from './setup/CustomizeModal.svelte';
  import FlowPicker from './setup/FlowPicker.svelte';
  import HowItWillRun from './setup/HowItWillRun.svelte';
  import { configForFlow, defaultFlowId, isHttp } from './setup/newItemModel';
  import { usePreview } from './setup/preview.svelte';
  import { depthNote, planFromConfig, planFromPreview } from './setup/runPlan';
  import Segments from './setup/Segments.svelte';
  import { AUTONOMIES, DEPTHS } from './setup/words';

  let { item: d, canEdit = true }: { item: FactoryItemDetail; canEdit?: boolean } = $props();
  const uid = $props.id();
  /** Its start failed, so nothing ran yet: it can still be changed. */
  const failed = $derived(d.state === 'failed' && !d.flow_run_id);
  const waits = $derived(d.state === 'queued' || failed);
  /** It waits, and this person may change it. */
  const queued = $derived(waits && canEdit);
  let busy = $state(false);
  let failure = $state<string | null>(null);
  let customizing = $state(false);

  $effect(() => {
    if (!queued) return;
    void threadFlows.loadPresets(d.workspace_id);
    if (!factorySettings.of(d.workspace_id)) void factorySettings.load(d.workspace_id);
  });

  const asked = usePreview(() => d.workspace_id, () => req);
  // The daemon names the keys the item set, `roles` as one. Until the plan
  // without them is here, that key means every role; then only the changed ones.
  const patch = $derived.by((): FactoryConfigPatch => {
    if (!d.config) return {};
    const keys = d.config_changes ?? [];
    const plain = asked.base?.config;
    if (!queued) return patchFromChanges(d.config, keys.filter((k) => k !== 'roles' && k !== 'turn_budgets'));
    if (!plain || !keys.length) return patchFromChanges(d.config, keys);
    const all = diffConfig(plain, d.config) as Record<string, unknown>;
    return Object.fromEntries(Object.entries(all).filter(([k]) => keys.some((c) => c.split('.')[0] === k)));
  });
  const preset = $derived(threadFlows.presets.find((p) => p.id === d.flow?.id) ?? null);
  const defaultFlow = $derived(threadFlows.presets.find((p) => p.id === defaultFlowId(d.kind, factorySettings.of(d.workspace_id)?.settings, threadFlows.presets)) ?? null);

  const req = $derived.by((): FactoryPreviewReq | null =>
    queued
      ? {
          kind: d.kind, depth: d.depth, autonomy: d.autonomy,
          ...(d.repo_id ? { repo_id: d.repo_id } : d.folder ? { path: d.folder } : {}),
          ...(d.base_from === 'item' && d.base_branch ? { base_branch: d.base_branch } : {}),
          ...(d.flow && !d.flow.missing ? { flow_id: d.flow.id } : {}),
          ...(d.skills?.length ? { skills: d.skills } : {}), ...(d.links?.length ? { links: d.links } : {}), ...(d.instructions ? { instructions: d.instructions } : {}),
          ...(Object.keys(patch).length ? { config: patch } : {}),
        }
      : null,
  );
  const plan = $derived(queued ? (asked.preview ? planFromPreview(asked.preview) : null) : d.config ? planFromConfig(d.config, d.config_changes ?? [], roleLabel) : null);
  const config = $derived(queued && asked.base ? applyPatch(asked.base.config, patch) : (d.config ?? null));
  const when = $derived(
    !waits ? null
      : failed ? { waits: true, text: 'It did not start. Change what is wrong, then try again.' }
      : d.position ? { waits: true, text: `Number ${d.position} in the queue. ${d.queue_reason ?? ''}`.trim() }
      : { waits: true, text: d.queue_reason ?? 'On hold: waits until you start it' },
  );

  async function save(change: FactoryPatchReq): Promise<void> {
    busy = true;
    failure = null;
    try {
      factory.put(await factoryApi.patchFactoryItem(d.id, change));
    } catch (e) {
      failure = (e as { status?: number } | null)?.status === 409 ? 'It has started in the meantime, so its set-up is fixed now.' : loadErrorText(e);
      void factory.loadItem(d.id);
    } finally {
      busy = false;
    }
  }
  const saveConfig = (next: FactoryConfigPatch): Promise<void> => save({ config: next });
</script>

<div class="sv" data-testid="item-setup">
  {#if failure}<Notice tone="danger" title="Couldn’t save the change." ondismiss={() => (failure = null)}>{failure}</Notice>{/if}
  {#if d.flow?.missing}<Notice tone="warn" title="Its flow was deleted.">{queued ? 'Choose another flow before it starts.' : 'The run keeps the settings it started with.'}</Notice>{/if}

  {#if queued}
    <div class="field"><span class="field-label">Flow</span>
      <FlowPicker presets={threadFlows.presets} loading={threadFlows.presetsLoading} error={threadFlows.presetsError} value={d.flow?.id ?? null} {defaultFlow} defaultLabel="Default for this kind" disabled={busy} testid="setup-flow"
        onchange={(id) => { const to = id ?? defaultFlow?.id; if (to && to !== d.flow?.id) void save({ flow_id: to, config: configForFlow(patch).config }); }} /></div>
    <div class="sv-two">
      <Segments label="Depth" options={DEPTHS} value={d.depth} disabled={busy} note={depthNote(plan)} testid="setup-depth" onchange={(v: FactoryDepth) => void save({ depth: v })} />
      <div class="field"><label for="{uid}-a">Autonomy</label>
        <select id="{uid}-a" class="input" value={d.autonomy} disabled={busy} data-testid="setup-autonomy" onchange={(e) => void save({ autonomy: e.currentTarget.value as FactoryAutonomy })}>{#each AUTONOMIES as a (a.id)}<option value={a.id}>{a.label}</option>{/each}</select>
        <span class="hint">{AUTONOMIES.find((a) => a.id === d.autonomy)?.hint}</span></div>
    </div>
  {:else}
    <dl class="sv-facts">
      <div><dt>Flow</dt><dd dir="auto">{d.flow?.name ?? d.flow_name ?? 'Not recorded'}</dd></div>
      <div><dt>Depth</dt><dd>{DEPTH_LABEL[d.depth]}</dd></div>
      <div><dt>Autonomy</dt><dd>{AUTONOMY_LABEL[d.autonomy]}</dd></div>
    </dl>
  {/if}

  <div class="sv-plan">
    <HowItWillRun title={waits ? 'How it will run' : 'How it runs'} {plan} {when} loading={queued && asked.loading} error={queued ? asked.error : d.config ? null : 'This item has no recorded settings.'} onretry={queued ? asked.retry : undefined}
      {patch} {config} base={queued ? (asked.base?.config ?? null) : null}
      onreset={queued ? (p) => void saveConfig(withoutPath(patch, p)) : undefined} oncustomize={queued ? () => (customizing = true) : undefined}
      onraise={queued && !busy ? (n) => void saveConfig(withPath(patch, 'max_worktrees', n)) : undefined} />
  </div>
  {#if waits && !canEdit}<p class="sv-note">{READ_ONLY}</p>{:else if !queued}<p class="sv-note">These settings were fixed when the run started.{#if d.config_changes?.includes('roles')} Some of its models were picked for this item.{/if}</p>{/if}

  <section>
    <h3>Where and with what</h3>
    <dl class="sv-facts">
      <div><dt>{d.folder ? 'Folder' : 'Repository'}</dt><dd class="mono" dir="ltr" title={d.folder ?? undefined}>{d.folder ? shortenHomePath(d.folder) : (d.repo_name ?? 'None')}</dd></div>
      {#if d.folder}<div data-testid="setup-no-git"><dt>Where changes go</dt><dd>Straight into the files of this folder. It is not in Git, so there is no branch to go back to.</dd></div>
      {:else}<div><dt>Base branch</dt><dd class="mono" dir="ltr">{d.base_branch ?? 'The current branch'}</dd></div>{/if}
    </dl>
    {#if d.attachments?.length}
      <div class="sv-line" data-testid="setup-files"><span>Files</span>
        <ul class="sv-files">{#each d.attachments as a, i (i)}<li><bdi class="sv-file">{a.name ?? 'Unnamed file'}</bdi><span>{formatBytes(a.bytes)}</span></li>{/each}</ul>
        {#if queued}<button type="button" class="btn small" disabled={busy} onclick={() => void save({ attachments: [] })}>{d.attachments.length === 1 ? 'Remove the file' : 'Remove the files'}</button>{/if}</div>
    {/if}
    {#if queued}
      <div class="field"><span class="field-label">Links</span><ChipList values={d.links ?? []} label="Links" placeholder="Paste a link" splitOn={/\s+/} check={(v) => (isHttp(v) ? null : 'A link starts with https:// or http://.')} disabled={busy} onchange={(v) => void save({ links: v })} /></div>
      <div class="field"><span class="field-label">Skills</span><SkillsField values={d.skills ?? []} disabled={busy} testid="setup-skills" onchange={(v) => void save({ skills: v })} /></div>
      <div class="field"><label for="{uid}-i">Instructions for every agent</label><textarea id="{uid}-i" class="input grow" style:--min-rows={3} dir="auto" value={d.instructions ?? ''} disabled={busy} onchange={(e) => void save({ instructions: e.currentTarget.value.trim() })}></textarea></div>
    {:else}
      {#if d.links?.length}<p class="sv-line"><span>Links</span>{#each d.links as l (l)}<button type="button" class="sv-link ellipsis" dir="ltr" onclick={() => void openExternal(l)}>{l}</button>{/each}</p>{/if}
      {#if d.skills?.length}<p class="sv-line"><span>Skills</span>{d.skills.join(', ')}</p>{/if}
      {#if d.instructions}<p class="sv-line pre" dir="auto"><span>Instructions</span>{d.instructions}</p>{/if}
    {/if}
  </section>
</div>

{#if customizing && asked.base}
  <CustomizeModal workspaceId={d.workspace_id} flowName={d.flow?.name ?? 'the flow'} {preset} base={asked.base.config} {patch}
    onclose={() => (customizing = false)} ondone={(p) => { customizing = false; void saveConfig(p); }} onsaved={(p) => { customizing = false; void save({ flow_id: p.id, config: {} }); }} />
{/if}

<style>
  .sv {
    display: flex;
    flex-direction: column;
    gap: var(--sp-6);
    max-inline-size: 760px;
  }
  .sv .field {
    margin-block-end: 0;
    min-inline-size: 0;
  }
  .sv-two {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(260px, 1fr));
    gap: var(--sp-6);
  }
  .sv-plan {
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
  }
  section {
    display: flex;
    flex-direction: column;
    gap: var(--sp-5);
  }
  h3 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .sv-facts {
    margin: 0;
    font-size: var(--fs-m);
  }
  .sv-facts div {
    display: flex;
    justify-content: space-between;
    gap: var(--sp-6);
    padding-block: var(--sp-3);
    border-block-end: 1px solid var(--separator);
  }
  dt,
  .sv-note,
  .sv-line span {
    color: var(--text-dim);
  }
  dd {
    margin: 0;
    min-inline-size: 0;
    overflow-wrap: anywhere;
    text-align: end;
  }
  .mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .sv-note,
  .sv-line {
    margin: 0;
    font-size: var(--fs-s);
  }
  .sv-line {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--sp-2);
    font-size: var(--fs-m);
  }
  .sv-files {
    margin: 0;
    padding: 0;
    list-style: none;
  }
  .sv-files li {
    display: flex;
    gap: var(--sp-4);
  }
  .sv-file {
    overflow-wrap: anywhere;
  }
  .sv-line.pre {
    white-space: pre-wrap;
  }
  .sv-link {
    max-inline-size: 100%;
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    text-align: start;
    cursor: pointer;
  }
  @media (max-width: 1024px) {
    .sv :global(.input) {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
