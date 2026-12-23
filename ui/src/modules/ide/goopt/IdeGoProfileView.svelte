<script lang="ts">
  import { getDateTimeFormat } from '../../../lib/intlCache';
  // Profiles (IdeGoOptPanel): what to capture (a test / benchmark, or a running service's
  // /debug/pprof), the project's stored profiles, and the selected one as a top-functions
  // table or a flame graph. Capture starts from the panel's Capture button only.
  import { untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import VirtualList from '../../../lib/components/VirtualList.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { viewport } from '../../../lib/stores/viewport.svelte';
  import { toastError } from '../../../lib/toastError';
  import { announceShown } from '../../../lib/announce.svelte';
  import type { GoProfileKind, GoProfileMeta, GoProfileTopRow } from '../../../lib/api/types';
  import { ide } from '../ideStore.svelte';
  import IdeGoFlameGraph from './IdeGoFlameGraph.svelte';
  import { formatValue, type GoProfileForm } from './ideGoOptModel';
  import { ideGoOpt } from './ideGoOptState.svelte';

  const v = $derived(ideGoOpt.view);
  const f = $derived(v.form);
  const view = $derived(ideGoOpt.profileView);
  const rowH = $derived(viewport.isMobile ? 44 : 26);

  const KINDS: { id: GoProfileKind; label: string }[] = [
    { id: 'cpu', label: 'CPU' }, { id: 'heap', label: 'Heap' }, { id: 'allocs', label: 'Allocations' },
    { id: 'goroutine', label: 'Goroutines' }, { id: 'block', label: 'Blocking' }, { id: 'mutex', label: 'Mutex contention' },
  ];

  // Once per project (the store keeps the list), and the kept profile's view once.
  $effect(() => {
    void ide.target.root;
    untrack(() => {
      void ideGoOpt.loadProfiles(ide.targetPayload);
      void ideGoOpt.openProfile(ide.targetPayload);
    });
  });

  function setForm(p: Partial<GoProfileForm>): void {
    ideGoOpt.patch({ form: { ...f, ...p } });
  }

  function pick(p: GoProfileMeta): void {
    ideGoOpt.patch({ profileId: p.id, sampleIndex: null, flameZoom: [] });
    void ideGoOpt.openProfile(ide.targetPayload);
  }

  async function remove(p: GoProfileMeta): Promise<void> {
    if (!(await confirmer.ask(`Delete the profile “${p.label}”?`, { title: 'Delete profile' }))) return;
    try {
      await ideGoOpt.deleteProfile(ide.targetPayload, p.id);
    } catch (e) {
      toastError('Couldn’t delete the profile', e);
    }
  }

  function setSample(name: string): void {
    ideGoOpt.patch({ sampleIndex: name, flameZoom: [] });
    void ideGoOpt.openProfile(ide.targetPayload);
  }

  const PROFILE_WHEN_FMT = getDateTimeFormat(undefined, { month: 'short', day: 'numeric', hour: '2-digit', minute: '2-digit' });
  const pct = (n: number): string => (view && view.total ? `${((n / view.total) * 100).toFixed(1)}%` : '—');
  const when = (ms: number): string => {
    if (!Number.isFinite(ms)) return '';
    const d = new Date(ms);
    return Number.isNaN(d.getTime()) ? '' : PROFILE_WHEN_FMT.format(d);
  };

  function openRow(r: GoProfileTopRow): void {
    if (r.file?.startsWith('/')) void ide.openFile(r.file, { line: r.line });
  }

  // Scroll of the top table is kept.
  let topEl: HTMLElement | undefined = $state();
  $effect(() => {
    const el = topEl;
    if (!el || !view) return;
    const top = untrack(() => v.profileScroll);
    const raf = requestAnimationFrame(() => {
      const vp = el.firstElementChild as HTMLElement | null;
      if (vp) vp.scrollTop = top;
    });
    return () => cancelAnimationFrame(raf);
  });
  let timer: ReturnType<typeof setTimeout> | undefined;
  function onScroll(e: Event): void {
    const top = (e.target as HTMLElement).scrollTop;
    clearTimeout(timer);
    timer = setTimeout(() => {
      timer = undefined;
      ideGoOpt.patch({ profileScroll: top });
    }, 150);
  }
  $effect(() => () => {
    clearTimeout(timer);
    timer = undefined;
  });
</script>

<div class="gp">
  <div class="gp-side">
    <form class="gp-form" onsubmit={(e) => e.preventDefault()} aria-label="What to profile">
      <label>Profile
        <select class="input" value={f.kind} onchange={(e) => setForm({ kind: e.currentTarget.value as GoProfileKind })}>
          {#each KINDS as k (k.id)}<option value={k.id}>{k.label}</option>{/each}
        </select>
      </label>
      <div class="gp-src" role="group" aria-label="Source">
        <button type="button" aria-pressed={f.source === 'test'} class="gopt-chip" class:on={f.source === 'test'} onclick={() => setForm({ source: 'test' })}>Test or benchmark</button>
        <button type="button" aria-pressed={f.source === 'url'} class="gopt-chip" class:on={f.source === 'url'} onclick={() => setForm({ source: 'url' })}>Running service</button>
      </div>
      {#if f.source === 'test'}
        <label>Package folder<input class="input mono" dir="ltr" value={f.package} placeholder="./pkg/cache" onchange={(e) => setForm({ package: e.currentTarget.value })} /></label>
        <label>Benchmarks (-bench)<input class="input mono" dir="ltr" value={f.bench} placeholder="BenchmarkParse" onchange={(e) => setForm({ bench: e.currentTarget.value })} /></label>
        <label>Tests (-run)<input class="input mono" dir="ltr" value={f.run} placeholder={f.bench ? '^$ (none)' : 'all'} onchange={(e) => setForm({ run: e.currentTarget.value })} /></label>
        <label>Bench time<input class="input mono" dir="ltr" value={f.benchtime} placeholder="1s or 1000x" onchange={(e) => setForm({ benchtime: e.currentTarget.value })} /></label>
        {#if f.kind === 'goroutine'}<p class="gp-hint warn">go test can't write a goroutine profile — use a running service.</p>{/if}
      {:else}
        <label>Service URL<input class="input mono" dir="ltr" value={f.url} placeholder="http://localhost:6060" onchange={(e) => setForm({ url: e.currentTarget.value })} /></label>
        {#if f.kind === 'cpu'}
          <label>Seconds<input class="input" dir="ltr" type="number" min="1" max="600" value={f.seconds} onchange={(e) => setForm({ seconds: Number(e.currentTarget.value) || 30 })} /></label>
        {/if}
        <p class="gp-hint">Needs <span class="mono">net/http/pprof</span> in the service.</p>
      {/if}
    </form>
    {#if ideGoOpt.running === 'profile'}
      <div class="gp-hint" use:announceShown={'Capturing…'}><span class="spinner" aria-hidden="true"></span> Capturing…</div>
    {/if}
    <LoadState what="profiles" variant="compact" loading={ideGoOpt.profiles === null && !ideGoOpt.profilesError} error={ideGoOpt.profilesError} empty={!ideGoOpt.profiles?.length} onretry={() => void ideGoOpt.loadProfiles(ide.targetPayload, true)}>
      {#snippet emptyView()}<p class="gp-hint">No profiles yet. Capture one above.</p>{/snippet}
      <ul class="gp-profiles" aria-label="Profiles">
        {#each ideGoOpt.profiles ?? [] as p (p.id)}
          <li class:sel={v.profileId === p.id}>
            <button type="button" class="gp-prof" onclick={() => pick(p)}>
              <span class="gp-pk">{KINDS.find((k) => k.id === p.kind)?.label ?? p.kind}</span>
              <span class="gp-pl">{p.label}</span>
              <span class="gp-pt">{when(p.created_at)}</span>
            </button>
            <button type="button" class="icon-btn" aria-label="Delete profile" title="Delete profile" onclick={() => void remove(p)}><Icon name="trash" size={12} /></button>
          </li>
        {/each}
      </ul>
    </LoadState>
  </div>

  <div class="gp-main">
    {#if !v.profileId}
      <EmptyState variant="panel" icon="chart" title="Profile with pprof" body="Pick what to profile and press Capture. Profiles are kept with the project; open one to see its top functions and flame graph." />
    {:else}
      <LoadState what="the profile" loading={ideGoOpt.profileLoading} error={ideGoOpt.profileError} empty={!view} onretry={() => void ideGoOpt.openProfile(ide.targetPayload, true)}>
        {#if view}
          <div class="gp-bar">
            <select class="input" aria-label="Sample type" value={view.sample_index} onchange={(e) => setSample(e.currentTarget.value)}>
              {#each view.sample_types as t (t)}<option value={t.split('/')[0]}>{t.split('/')[0].replaceAll('_', ' ')}</option>{/each}
            </select>
            <span class="gp-total">Total {formatValue(view.total, view.unit)}</span>
            <span class="gp-spacer"></span>
            <div class="gp-src" role="group" aria-label="View">
              <button type="button" aria-pressed={v.profileMode === 'top'} class="gopt-chip" class:on={v.profileMode === 'top'} onclick={() => ideGoOpt.patch({ profileMode: 'top' })}>Top</button>
              <button type="button" aria-pressed={v.profileMode === 'flame'} class="gopt-chip" class:on={v.profileMode === 'flame'} onclick={() => ideGoOpt.patch({ profileMode: 'flame' })}>Flame graph</button>
            </div>
          </div>
          {#if view.total === 0}
            <EmptyState variant="panel" icon="chart" title="No samples" body="The profile holds no samples of this type. Run longer, or pick another sample type." />
          {:else if v.profileMode === 'top'}
            <div class="gp-top" role="table" aria-label="Top functions">
              <div class="gp-tr gp-th" role="row"><span role="columnheader">Flat</span><span role="columnheader">Flat %</span><span role="columnheader">Cum</span><span role="columnheader">Cum %</span><span role="columnheader">Function</span></div>
              <div class="gp-tbody" bind:this={topEl} onscrollcapture={onScroll}>
                <VirtualList items={view.top} estimateHeight={rowH} class="gp-vlist" key={(r) => r.name}>
                  {#snippet row(r)}
                    <button type="button" class="gp-tr" role="row" style:block-size="{rowH}px" onclick={() => openRow(r)} title={r.file ? `${r.file}:${r.line}` : r.name}>
                      <span role="cell">{formatValue(r.flat, view.unit)}</span><span role="cell">{pct(r.flat)}</span>
                      <span role="cell">{formatValue(r.cum, view.unit)}</span><span role="cell">{pct(r.cum)}</span>
                      <span role="cell" class="gp-fn">{r.name}</span>
                    </button>
                  {/snippet}
                </VirtualList>
              </div>
            </div>
          {:else}
            <IdeGoFlameGraph root={view.flame} unit={view.unit} />
          {/if}
        {/if}
      </LoadState>
    {/if}
  </div>
</div>

<style>
  .gp { flex: 1; min-block-size: 0; display: flex; container-type: inline-size; }
  .gp-side { flex: 0 0 min(280px, 38%); display: flex; flex-direction: column; gap: 6px; min-block-size: 0; overflow-y: auto; padding: 8px 10px; border-inline-end: 1px solid var(--border); font-size: var(--fs-xs); }
  .gp-form { display: flex; flex-direction: column; gap: 6px; }
  .gp-form label { display: flex; flex-direction: column; gap: 2px; color: var(--text-dim); }
  .gp-form :global(.input) { font-size: var(--fs-xs); color: var(--text); }
  .gp-src { display: flex; flex-wrap: wrap; gap: 6px; }
  .gp-hint { margin: 0; color: var(--text-dim); display: flex; align-items: center; gap: 6px; }
  .gp-hint.warn { color: var(--warning); }
  .mono { font-family: var(--font-mono); }
  .gp-profiles { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; }
  .gp-profiles li { display: flex; align-items: center; border-radius: var(--radius-s); }
  .gp-profiles li.sel { background: var(--sel-fill); box-shadow: var(--sel-edge); }
  .gp-prof { flex: 1; min-inline-size: 0; display: grid; grid-template-columns: auto 1fr; gap: 0 8px; padding: 4px 6px; border: 0; background: transparent; color: var(--text); text-align: start; font-size: var(--fs-xs); cursor: pointer; }
  .gp-pk { font-weight: 600; }
  .gp-pl { overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); }
  .gp-pt { grid-column: 1 / -1; color: var(--text-dim); }
  .gp-main { flex: 1; min-inline-size: 0; min-block-size: 0; display: flex; flex-direction: column; }
  .gp-bar { display: flex; align-items: center; gap: 8px; flex-wrap: wrap; padding: 6px 10px; border-block-end: 1px solid var(--separator); font-size: var(--fs-xs); }
  .gp-bar :global(.input) { font-size: var(--fs-xs); inline-size: auto; }
  .gp-total { font-variant-numeric: tabular-nums; color: var(--text-dim); }
  .gp-spacer { flex: 1; }
  .gp-top { flex: 1; min-block-size: 0; display: flex; flex-direction: column; font-size: var(--fs-xs); }
  .gp-tbody { flex: 1; min-block-size: 0; display: flex; flex-direction: column; }
  .gp-tbody :global(.gp-vlist) { flex: 1; min-block-size: 0; }
  .gp-tr { display: grid; grid-template-columns: 80px 56px 80px 56px 1fr; align-items: center; gap: 8px; inline-size: 100%; padding-inline: 10px; border: 0; background: transparent; color: var(--text); font-size: var(--fs-xs); text-align: end; font-variant-numeric: tabular-nums; cursor: pointer; }
  .gp-th { block-size: 24px; color: var(--text-dim); cursor: default; border-block-end: 1px solid var(--separator); }
  button.gp-tr:hover { background: var(--hover); }
  .gp-fn, .gp-th span:last-child { text-align: start; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-family: var(--font-mono); }
  .gopt-chip { display: inline-flex; align-items: center; min-block-size: 24px; padding-inline: 8px; border: 1px solid var(--border); border-radius: 999px; background: transparent; color: var(--text-dim); font-size: var(--fs-xs); cursor: pointer; }
  .gopt-chip.on { border-color: var(--accent-solid); background: var(--accent-soft); color: var(--accent-text); }
  @container (max-inline-size: 620px) {
    .gp { flex-direction: column; overflow-y: auto; }
    .gp-side { flex: none; overflow: visible; border-inline-end: 0; border-block-end: 1px solid var(--border); }
    .gp-main { min-block-size: 360px; }
    .gp-tr { grid-template-columns: 64px 48px 64px 48px 1fr; gap: 4px; }
  }
  @media (pointer: coarse) {
    .gopt-chip, .gp-form :global(.input), .gp-prof, .gp-profiles :global(.icon-btn) { min-block-size: var(--hit-min); }
  }
</style>
