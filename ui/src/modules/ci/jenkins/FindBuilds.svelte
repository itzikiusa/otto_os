<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  import { ListWindow } from '../../../lib/listWindow.svelte';
  // Find builds (DESIGN §3, §7; mockup 4): search across jobs by version,
  // branch, commit, parameter value or person — on the daemon's build-facts
  // cache (no request to Jenkins). One connection or all. The cache covers
  // jobs opened or pinned; "Search all jobs" fills the rest on request (four
  // reads at a time, with progress, cancellable). Opened from ⌘K, the jobs
  // pane's ⋯, or text in the jobs filter + Tab.
  import Modal from '../../../lib/components/Modal.svelte';
  import Badge from '../../../lib/components/Badge.svelte';
  import { focusOnMount } from '../../../lib/focusOnMount';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import StatusGlyph, { type GlyphStatus } from '../../../lib/components/StatusGlyph.svelte';
  import { jenkinsApi } from '../../../lib/api/jenkins';
  import { loadErrorText } from '../../../lib/loadError';
  import { toastError } from '../../../lib/toastError';
  import { rel } from '../../../lib/stores/now.svelte';
  import type { JenkinsBuildHit, JenkinsBuildSearch, JenkinsController, JenkinsFillState } from '../../../lib/api/types';
  import { versionText } from './buildFacts';
  import { getJenkinsViewState, setJenkinsViewState } from './jenkinsViewState';
  import { buildStatus, jobLabel } from './jenkinsModel';

  interface Props {
    controller: JenkinsController;
    query: string;
    onopen: (hit: JenkinsBuildHit) => void;
    onclose: () => void;
  }
  let { controller, query, onopen, onclose }: Props = $props();

  // Kept per connection: an empty start reopens the last query and scope.
  // svelte-ignore state_referenced_locally
  const kept = getJenkinsViewState(controller.id)?.find;
  // svelte-ignore state_referenced_locally
  let q = $state(query || kept?.q || '');
  let all = $state(kept?.all ?? false);
  let res = $state.raw<JenkinsBuildSearch | null>(null);
  let loading = $state(false);
  let error = $state('');
  let active = $state(0);
  let hitsEl = $state<HTMLUListElement | undefined>(undefined);
  const hitWin = new ListWindow('li:not(.lw-spacer)', { min: 150, rowH: 48, overscan: 12, selfScroll: true });
  let fill = $state.raw<JenkinsFillState | null>(null);
  let seq = 0;

  const GLYPH: Record<string, GlyphStatus> = { running: 'running', succeeded: 'success', failed: 'failed', unstable: 'needs', aborted: 'idle', not_built: 'idle', none: 'idle' };
  const MATCHED: Record<string, string> = { version: 'version', branch: 'branch', commit: 'commit', parameter: 'parameter', person: 'person', name: 'name' };

  async function run(): Promise<void> {
    const text = q.trim();
    const my = ++seq;
    if (!text) {
      res = null;
      error = '';
      loading = false;
      return;
    }
    loading = true;
    try {
      const r = await jenkinsApi.searchBuilds(text, { controller: all ? undefined : controller.id, limit: 50 });
      if (my !== seq) return;
      res = r;
      error = '';
      active = 0;
    } catch (e) {
      if (my === seq) error = loadErrorText(e);
    } finally {
      if (my === seq) loading = false;
    }
  }

  // Typing searches after a pause (and is kept); switching scope too.
  $effect(() => {
    const find = { q, all };
    const t = setTimeout(() => {
      setJenkinsViewState(controller.id, { find });
      void run();
    }, 200);
    return () => clearTimeout(t);
  });

  // The fill's progress line: read each second while it runs and this dialog
  // is open (it was started by the person here; nothing runs on its own).
  $effect(() => {
    if (fill?.state !== 'running') return;
    const t = setTimeout(async () => {
      try {
        fill = await jenkinsApi.fillState(controller.id);
        if (fill.state !== 'running') void run();
      } catch {
        fill = null;
      }
    }, 1000);
    return () => clearTimeout(t);
  });

  async function startFill(): Promise<void> {
    try {
      fill = await jenkinsApi.startFill(controller.id);
    } catch (e) {
      toastError('Couldn’t start reading every job', e);
    }
  }

  async function cancelFill(): Promise<void> {
    try {
      fill = await jenkinsApi.cancelFill(controller.id);
    } catch (e) {
      toastError('Couldn’t stop reading', e);
    }
  }

  const rows = $derived(res?.rows ?? []);
  const hitRange = $derived(hitWin.range(rows.length));
  $effect(() => { void hitRange; hitWin.measure(hitsEl); });
  function keys(e: KeyboardEvent): void {
    if (e.key === 'ArrowDown' || e.key === 'ArrowUp') {
      e.preventDefault();
      if (rows.length) active = (active + (e.key === 'ArrowDown' ? 1 : rows.length - 1)) % rows.length;
      document.getElementById(`fb-hit-${active}`)?.scrollIntoView({ block: 'nearest' });
    } else if (e.key === 'Enter' && !isImeComposing(e) && rows[active]) {
      e.preventDefault();
      onopen(rows[active]);
    } else if (e.key === 'Tab' && !e.shiftKey && e.target instanceof HTMLInputElement) {
      // Tab switches the scope (mockup 4: "tab next scope").
      e.preventDefault();
      all = !all;
    }
  }
</script>

<Modal title="Find builds" width={640} {onclose}>
  <div class="fb" data-testid="jk-find-builds">
    <div class="top">
      <input
        class="input grow"
        type="search"
        dir="auto"
        use:focusOnMount
        aria-label="Find builds"
        aria-controls="fb-hits"
        aria-activedescendant={rows[active] ? `fb-hit-${active}` : undefined}
        placeholder="Version, branch, commit, parameter or person"
        bind:value={q}
        onkeydown={keys}
        data-testid="jk-find-input"
      />
      <div class="segmented" role="group" aria-label="Where">
        <button type="button" class:active={!all} aria-pressed={!all} onclick={() => (all = false)} title={controller.name}>This connection</button>
        <button type="button" class:active={all} aria-pressed={all} onclick={() => (all = true)}>All</button>
      </div>
    </div>

    {#if error}
      <LoadState variant="compact" what="the search" {error} onretry={() => void run()} empty />
    {:else if !q.trim()}
      <p class="hint">Type a version (1.02.03), a branch, a commit, a parameter value or who started it.</p>
    {:else if loading && !res}
      <LoadState variant="compact" what="builds" loading empty rows={4} />
    {:else if res && rows.length === 0}
      <p class="hint">No builds match “{q.trim()}” in the {res.jobs_searched} jobs Otto has read.</p>
    {:else}
      <ul class="hits" id="fb-hits" role="listbox" aria-label="Builds" bind:this={hitsEl} bind:clientHeight={hitWin.viewH} onscroll={hitWin.onscroll}>
        {#if hitRange.top}<li class="lw-spacer" aria-hidden="true" style:block-size="{hitRange.top}px"></li>{/if}
        {#each rows.slice(hitRange.start, hitRange.end) as h, offset (`${h.controller_id}|${h.job}#${h.number}`)}
          {@const i = hitRange.start + offset}
          {@const st = buildStatus(h)}
          <li role="option" id="fb-hit-{i}" aria-selected={i === active}>
            <button type="button" class="hit" class:active={i === active} onclick={() => onopen(h)} onmouseenter={() => (active = i)}>
              <StatusGlyph status={GLYPH[st.key]} />
              <span class="what">
                <span class="l1"><b dir="auto">{jobLabel(h.job)}</b> #{h.number}{#if all}<span class="dim">{' · '}{h.controller_name}</span>{/if}</span>
                <span class="l2">
                  {#if versionText(h)}<span class="mono ver">{versionText(h)}</span>{/if}
                  <span class="dim">{st.label}{h.branch ? ` · ${h.branch}` : ''}</span>
                  {#each h.matched as m (m)}<Badge variant="outline" label={MATCHED[m] ?? m} />{/each}
                </span>
              </span>
              <span class="when dim">{[h.started_by, rel(h.timestamp, { compact: true })].filter(Boolean).join(' · ')}</span>
            </button>
          </li>
        {/each}
        {#if hitRange.bottom}<li class="lw-spacer" aria-hidden="true" style:block-size="{hitRange.bottom}px"></li>{/if}
      </ul>
    {/if}

    <div class="foot">
      {#if fill?.state === 'running'}
        <span class="dim">Reading {fill.jobs_done} of {fill.jobs_total || '…'} jobs · {fill.builds_added} builds added</span>
        <button type="button" class="btn small" onclick={() => void cancelFill()}>Stop</button>
      {:else}
        <span class="dim">{res ? `Searched ${res.jobs_searched} jobs Otto has opened or pinned.` : 'Searches the jobs Otto has opened or pinned.'}{fill?.state === 'done' ? ' Every job was read.' : ''}</span>
        <button type="button" class="btn small" onclick={() => void startFill()} title="Reads each job’s newest 30 builds from {controller.name}, four at a time">Search all jobs…</button>
      {/if}
    </div>
  </div>
</Modal>

<style>
  .fb {
    display: flex;
    flex-direction: column;
    gap: 8px;
    min-height: 0;
  }
  .top {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
  }
  .grow {
    flex: 1 1 240px;
    min-width: 0;
  }
  .hint {
    margin: 0;
    padding: 8px 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .hits {
    list-style: none;
    margin: 0;
    padding: 0;
    max-height: min(60vh, 520px);
    overflow-y: auto;
  }
  .hit {
    display: flex;
    align-items: center;
    gap: 10px;
    inline-size: 100%;
    min-block-size: 44px;
    padding: 6px 8px;
    border: 0;
    border-radius: var(--radius-m);
    background: transparent;
    color: var(--text);
    text-align: start;
    cursor: pointer;
  }
  .hit.active {
    background: var(--hover);
  }
  .what {
    display: flex;
    flex-direction: column;
    gap: 2px;
    flex: 1;
    min-width: 0;
  }
  .l1,
  .l2 {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    min-width: 0;
  }
  .ver {
    padding: 0 4px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
  }
  .dim,
  .when {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .when {
    flex: none;
    white-space: nowrap;
  }
  .foot {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    justify-content: space-between;
    padding-top: 6px;
    border-top: 1px solid var(--separator);
  }
</style>
