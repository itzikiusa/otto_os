<script lang="ts">
  // Factory's workspace settings (#/factory/settings): what new work items
  // start from, which models the roles use, how much runs at once, and where
  // the repository search looks. The first panel says what is in force now.
  import { untrack } from 'svelte';
  import { announceShown } from '../../lib/announce.svelte';
  import type { FactoryAutonomy, FactoryDepth, FactorySettings, FlowPresetConfig, FlowRoleAssignment } from '../../lib/api/types';
  import FolderPicker from '../../lib/components/LazyFolderPicker.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import PageBody from '../../lib/components/PageBody.svelte';
  import { shortenHomePath } from '../../lib/homePath';
  import { guardUnsaved } from '../../lib/leaveGuard';
  import { pageLiveQuery } from '../../lib/pagePoll.svelte';
  import { usePageActive } from '../../lib/pageActive.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { router } from '../../lib/router.svelte';
  import { safeJsonClone } from '../../lib/safeJson';
  import { toasts } from '../../lib/toast.svelte';
  import { factorySettings } from './factorySettings.svelte';
  import { fieldProblem, ROLE_INFO, sameValue, type FieldMeta } from './flowFields';
  import { threadFlows } from './flows/threadFlowsStore.svelte';
  import { BUILTIN_FOR_KIND } from './setup/newItemModel';
  import FlowFieldRow from './setup/FlowFieldRow.svelte';
  import FlowPicker from './setup/FlowPicker.svelte';
  import { slotLine } from './factoryModel';
  import { factory } from './factoryStore.svelte';
  import { flowsOwn } from './setup/roleDefaults';
  import ModelPick from './setup/ModelPick.svelte';
  import Segments from './setup/Segments.svelte';
  import { AUTONOMIES, DEPTHS, KINDS } from './setup/words';

  let { workspaceId, canEdit }: { workspaceId: string; canEdit: boolean } = $props();
  const pageActive = usePageActive();
  const uid = $props.id();

  const resp = $derived(factorySettings.of(workspaceId));
  const saved = $derived(resp?.settings ?? null);
  const now = $derived(resp?.limits ?? null);
  let draft = $state.raw<FactorySettings | null>(null);
  let base = $state.raw<FactorySettings | null>(null);
  let busy = $state(false);
  let failure = $state<string | null>(null);
  let picking = $state(false);

  // Limits move while agents work: re-read on item changes, and on a resync.
  $effect(() => {
    const wid = workspaceId;
    const poll = pageLiveQuery({ run: async () => {
        void factory.loadSlots(wid);
        return factorySettings.load(wid);
      }, on: ['factory_item_updated'], fallbackMs: 30_000 }, pageActive);
    return () => poll.stop();
  });
  $effect(() => void threadFlows.loadPresets(workspaceId));
  // Values saved elsewhere arrive while nothing is being edited here.
  $effect(() => {
    const s = saved;
    if (!s) return;
    untrack(() => {
      if (draft && base && !sameValue(draft, base)) return;
      base = s;
      draft = safeJsonClone(s);
    });
  });
  const dirty = $derived(!!draft && !!base && !sameValue(draft, base));
  $effect(() => guardUnsaved(() => dirty, { what: 'the Factory settings' }));
  const off = $derived(!canEdit || busy);

  const set = (patch: Partial<FactorySettings>): void => { if (draft) draft = { ...draft, ...patch }; };
  const NONE: FlowRoleAssignment = { provider: null, model: null, effort: null };

  const LIMITS: readonly FieldMeta[] = [
    { key: 'max_running_items', group: 'limits', label: 'Work items running at once', hint: 'More wait in the queue and start by themselves, oldest first.', kind: 'count', min: 1, max: 20, def: 3 },
    { key: 'max_parallel_agents', group: 'limits', label: 'Most agents per work item', hint: 'A cap over every flow’s own number.', kind: 'count', min: 1, max: 32, nullable: true, nullWord: 'Each flow’s own', def: null },
    { key: 'run_budget_secs', group: 'limits', label: 'Time for a whole run', hint: 'The run pauses with its result when it has worked this long.', kind: 'minutes', min: 0, max: 100_000, zeroWord: 'no limit', nullable: true, nullWord: 'No limit', def: null },
    { key: 'run_budget_tokens', group: 'limits', label: 'New tokens for a whole run', hint: 'Input not served from cache, plus output.', kind: 'tokens', min: 0, zeroWord: 'no limit', nullable: true, nullWord: 'No limit', def: null },
  ];
  const wrong = $derived(LIMITS.find((f) => draft && fieldProblem(f, (draft as unknown as Record<string, unknown>)[f.key])));
  const START: FieldMeta = { key: 'auto_start', group: 'limits', label: 'Start new items by themselves', hint: 'Off: every new item waits until you press Start.', kind: 'toggle', def: true };
  const asConfig = (s: FactorySettings): FlowPresetConfig => s as unknown as FlowPresetConfig;

  async function save(): Promise<void> {
    if (!draft || busy || wrong) return;
    busy = true;
    failure = null;
    try {
      await factorySettings.save(workspaceId, draft);
      base = factorySettings.of(workspaceId)?.settings ?? draft;
      draft = safeJsonClone(base);
      toasts.success('Factory settings saved', 'Items already running keep what they started with.');
    } catch (e) {
      failure = loadErrorText(e);
    } finally {
      busy = false;
    }
  }
  const slots = $derived(factory.slots[workspaceId] ?? null);
  const of = (n: number | null | undefined, max: number | null | undefined): string => (n == null ? 'Not known' : max == null ? String(n) : `${n} of ${max}`);
  const force = $derived(
    now
      ? [
          { id: 'items', label: 'Work items running', value: of(now.running_items, now.max_running_items), note: [slots?.asks ? slotLine(slots) : '', now.queued_items ? `${now.queued_items} in the queue` : 'None in the queue'].filter(Boolean).join(' · '), full: now.running_items != null && now.max_running_items != null && now.running_items >= now.max_running_items },
          { id: 'agents', label: 'Agents open', value: of(now.open_agents, now.max_linked_open), note: 'Shared by Factory and Threads', full: now.open_agents != null && now.max_linked_open != null && now.open_agents >= now.max_linked_open },
          { id: 'heavy', label: 'Heavy builds at once', value: now.heavy_slots == null ? 'Not known' : String(now.heavy_slots), note: 'Others wait their turn', full: false },
          { id: 'disk', label: 'Free disk space', value: now.free_disk_gb == null ? 'Not known' : `${Math.round(now.free_disk_gb)} GB`, note: now.min_free_disk_gb == null ? '' : `No new agent under ${Math.round(now.min_free_disk_gb)} GB`, full: now.free_disk_gb != null && now.min_free_disk_gb != null && now.free_disk_gb < now.min_free_disk_gb },
          { id: 'ram', label: 'Memory in use', value: now.ram_percent == null ? 'Not known' : `${Math.round(now.ram_percent)}%`, note: 'Of this Mac', full: false },
        ]
      : [],
  );
</script>

<div class="fs">
  <PageBody width="readable">
    <LoadState what="the Factory settings" variant="page" loading={factorySettings.loading || !resp} error={resp ? null : factorySettings.error} empty={!draft} onretry={() => void factorySettings.load(workspaceId)}>
      {#if draft && base}
        {@const d = draft}
        <div class="fs-body" data-testid="factory-settings">
          <section aria-labelledby="{uid}-now">
            <h2 id="{uid}-now">In force right now</h2>
            <dl class="fs-now" data-testid="factory-limits-now">
              {#each force as f (f.id)}<div class:full={f.full}><dt>{f.label}</dt><dd>{f.value}</dd><dd class="note">{f.note}</dd></div>{/each}
            </dl>
            <p class="fs-note">The agent limit is shared by the whole app. <button type="button" class="fs-link" onclick={() => router.go('settings/threads')}>Change it in Settings › Threads</button></p>
          </section>

          <section aria-labelledby="{uid}-new">
            <h2 id="{uid}-new">New work items start with</h2>
            <div class="fs-kinds">
              {#each KINDS as k (k.id)}
                <div class="field"><span class="field-label">Flow for {k.label.toLowerCase()} items</span>
                  <FlowPicker presets={threadFlows.presets} loading={threadFlows.presetsLoading} error={threadFlows.presetsError} label="Flow for {k.label.toLowerCase()} items" value={d.flow_by_kind[k.id]} testid="settings-flow-{k.id}"
                    defaultFlow={threadFlows.presets.find((p) => p.id === BUILTIN_FOR_KIND[k.id]) ?? null} defaultLabel="Otto’s default" disabled={off} onchange={(id) => set({ flow_by_kind: { ...d.flow_by_kind, [k.id]: id } })} /></div>
              {/each}
            </div>
            <Segments label="Depth" options={DEPTHS} value={d.depth} disabled={off} testid="settings-depth" onchange={(v: FactoryDepth) => set({ depth: v })} />
            <div class="field"><label for="{uid}-a">Autonomy</label>
              <select id="{uid}-a" class="input fs-select" value={d.autonomy} disabled={off} onchange={(e) => set({ autonomy: e.currentTarget.value as FactoryAutonomy })}>{#each AUTONOMIES as a (a.id)}<option value={a.id}>{a.label}</option>{/each}</select>
              <span class="hint">{AUTONOMIES.find((a) => a.id === d.autonomy)?.hint}</span></div>
            <div class="field"><label for="{uid}-b">Base branch</label>
              <input id="{uid}-b" class="input fs-select" dir="ltr" placeholder="The repository’s current branch" value={d.base_branch ?? ''} disabled={off} data-testid="settings-base" oninput={(e) => set({ base_branch: e.currentTarget.value.trim() || null })} />
              <span class="hint">The branch runs are built from. A repository without it uses its own default branch, and a work item can name another.</span></div>
            <div class="fs-rows"><FlowFieldRow field={START} config={asConfig(d)} base={asConfig(base)} disabled={off} onchange={(k, v) => set({ [k]: v })} /></div>
          </section>

          <section aria-labelledby="{uid}-lim">
            <h2 id="{uid}-lim">Limits</h2>
            <div class="fs-rows">
              {#each LIMITS as f (f.key)}<FlowFieldRow field={f} config={asConfig(d)} base={asConfig(base)} disabled={off} onchange={(k, v) => set({ [k]: v })} />{/each}
            </div>
          </section>

          <section aria-labelledby="{uid}-mod">
            <h2 id="{uid}-mod">Models</h2>
            <p class="fs-note">Used by every flow in this workspace, unless the work item picks another.</p>
            <div class="fs-rows">
              {#each ROLE_INFO as r (r.role)}
                {@const own = flowsOwn(resp?.flow_roles?.find((x) => x.role === r.role))}
                <div class="fs-role"><div><span class="fs-rname">{r.label}</span><p>{r.hint}</p>{#if !d.roles[r.role]?.provider && own.by}<p data-testid="settings-own-{r.role}">{own.by}</p>{/if}</div>
                  <ModelPick label={r.label} value={d.roles[r.role]} fallback={own.label} shared disabled={off} testid="settings-role-{r.role}" onchange={(v) => set({ roles: { ...d.roles, [r.role]: sameValue(v, NONE) ? null : v } })} /></div>
              {/each}
            </div>
          </section>

          <section aria-labelledby="{uid}-rep">
            <h2 id="{uid}-rep">Where to look for repositories</h2>
            <p class="fs-note">The repository list already covers this workspace’s folder and the folders around every repository you use. Add others here.</p>
            {#if d.scan_roots.length}
              <ul class="fs-roots" data-testid="settings-roots">
                {#each d.scan_roots as r (r)}
                  <li><Icon name="folder" size={14} /><span class="ellipsis" dir="ltr" title={r}>{shortenHomePath(r)}</span>
                    <button type="button" class="icon-btn" disabled={off} aria-label="Stop looking in {shortenHomePath(r)}" title="Remove" onclick={() => set({ scan_roots: d.scan_roots.filter((x) => x !== r) })}><Icon name="x" size={14} /></button></li>
                {/each}
              </ul>
            {/if}
            <button type="button" class="btn small" disabled={off} data-testid="settings-add-root" onclick={() => (picking = true)}><Icon name="plus" size={12} />Add folder…</button>
          </section>
        </div>
      {/if}
    </LoadState>
  </PageBody>
  {#if dirty}
    <footer class="fs-bar">
      <div class="fs-status">{#if failure}<Notice tone="danger" title="Couldn’t save the settings.">{failure}</Notice>{:else}<span use:announceShown={'Unsaved changes'}>{wrong ? `Check “${wrong.label}” before saving` : 'Unsaved changes'}</span>{/if}</div>
      <button type="button" class="btn" disabled={busy} onclick={() => { draft = base && safeJsonClone(base); failure = null; }}>Discard</button>
      <button type="button" class="btn primary" disabled={busy || !!wrong} data-testid="settings-save" onclick={() => void save()}>{busy ? 'Saving…' : 'Save settings'}</button>
    </footer>
  {/if}
</div>
{#if picking}
  <FolderPicker title="Look for repositories in" onpick={(p: string) => { picking = false; if (draft && !draft.scan_roots.includes(p)) set({ scan_roots: [...draft.scan_roots, p] }); }} onclose={() => (picking = false)} />
{/if}

<style>
  .fs {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
  }
  .fs-body {
    display: flex;
    flex-direction: column;
    gap: var(--sp-9);
    max-inline-size: 860px;
    container: cfg / inline-size;
  }
  h2 {
    margin: 0 0 var(--sp-4);
    font-size: var(--fs-l);
    font-weight: 600;
  }
  .fs-now {
    margin: 0;
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(150px, 1fr));
    gap: var(--sp-5) var(--sp-6);
    padding: var(--sp-5) var(--sp-6);
    border: 1px solid var(--border);
    border-radius: var(--radius-l);
    background: var(--surface);
  }
  .fs-now dt,
  .fs-now .note {
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .fs-now dd {
    margin: var(--sp-1) 0 0;
    font-size: var(--fs-l);
    font-variant-numeric: tabular-nums;
  }
  .fs-now .full dd:not(.note) {
    color: var(--warning);
  }
  .fs-note {
    margin: var(--sp-4) 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.45;
  }
  .fs-link {
    border: 0;
    padding: 0;
    background: transparent;
    color: var(--accent-text);
    font: inherit;
    text-decoration: underline;
    cursor: pointer;
  }
  .fs-kinds {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(300px, 1fr));
    gap: var(--sp-2) var(--sp-6);
  }
  .fs-kinds > .field {
    min-inline-size: 0;
  }
  .fs-body .field > label,
  .fs-body .field > .field-label {
    font-size: var(--fs-m);
    color: var(--text);
  }
  .fs-body .hint {
    font-size: var(--fs-s);
  }
  .fs-select {
    max-inline-size: 320px;
  }
  .fs-role {
    display: grid;
    grid-template-columns: minmax(140px, 0.7fr) minmax(0, 1.6fr);
    gap: var(--sp-3) var(--sp-6);
    align-items: start;
    padding-block: var(--sp-5);
    border-block-start: 1px solid var(--separator);
  }
  .fs-rname {
    font-size: var(--fs-m);
    font-weight: 500;
  }
  .fs-role p {
    margin: var(--sp-1) 0 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .fs-roots {
    list-style: none;
    margin: 0 0 var(--sp-4);
    padding: 0;
  }
  .fs-roots li {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    min-block-size: 32px;
    border-block-end: 1px solid var(--separator);
    font-size: var(--fs-m);
  }
  .fs-roots span {
    flex: 1;
    min-inline-size: 0;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .fs-bar {
    display: flex;
    align-items: center;
    gap: var(--sp-4);
    padding: var(--sp-5) var(--sp-7);
    border-block-start: 1px solid var(--separator);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .fs-status {
    flex: 1;
    min-inline-size: 0;
    color: var(--text-dim);
  }
  @container cfg (max-width: 560px) {
    .fs-role {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  @media (max-width: 1024px) {
    .fs :global(.input) {
      font-size: 16px; /* ui-guards: allow — 16px stops iOS zoom-on-focus */
    }
  }
</style>
