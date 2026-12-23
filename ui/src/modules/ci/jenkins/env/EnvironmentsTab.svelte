<script lang="ts">
  // The build page's Environments tab (DESIGN §9, mockup 8): per environment
  // the version git says it should run (the head of its branch + path in the
  // deploy repository), the build inside that version, when it changed, the
  // branch and path (a link on GitHub / GitLab / Bitbucket), the head commit,
  // By (whose change: the source commit's author, else the deploy commit's;
  // "approved by" from the build's answered steps, read once per build after
  // the rows paint, envModel.approvalFor), and a Live column when Argo CD knows a row's application (argoLinks.ts,
  // loaded only when a row names one; a `live` prop overrides). Pick two
  // rows to compare them; the source repository's releases sit below. Read
  // when the tab opens (a read under a minute old is reused; else the
  // daemon's saved answer shows at once while it refreshes), on Refresh, and
  // quietly every minute while the tab shows. Kept per connection + job (envState): the two rows compared,
  // the releases filter and kind, the scroll. Phone: stacked rows.
  import { onMount, tick, untrack } from 'svelte';
  import Badge from '../../../../lib/components/Badge.svelte';
  import Icon from '../../../../lib/components/Icon.svelte';
  import LoadState from '../../../../lib/components/LoadState.svelte';
  import RelTime from '../../../../lib/components/RelTime.svelte';
  import { openExternal } from '../../../../lib/external';
  import { usePageActive } from '../../../../lib/pageActive.svelte';
  import { pagePollWhileVisible } from '../../../../lib/pagePoll.svelte';
  import { viewport } from '../../../../lib/stores/viewport.svelte';
  import { lazyComponent } from '../../../../lib/lazy-component.svelte';
  import EnvCompareCard from './EnvCompareCard.svelte';
  import SourceRefs from './SourceRefs.svelte';
  import { envStore } from './envStore.svelte';
  import { getEnvViewState, setEnvViewState, togglePick } from './envState';
  import { approvalFor, changeBy, locationText, shortSha, type EnvLiveProvider } from './envModel';

  interface Props {
    /** The connection (Jenkins controller) id. */
    controller: string;
    job: string;
    /** The build on screen. */
    number?: number;
    /** Its ended deploy stages: one more ending re-reads the table at once. */
    deploysEnded?: number;
    /** Open another build of the job (the Build column). */
    onpick?: (n: number) => void;
    /** Argo CD: what the cluster runs for a row; absent = no Live column. */
    live?: EnvLiveProvider;
  }
  let { controller, job, number, onpick, live, deploysEnded = 0 }: Props = $props();

  const LinkEditor = lazyComponent(() => import('./LinkEditor.svelte'));

  // svelte-ignore state_referenced_locally
  let picked = $state.raw<string[]>(getEnvViewState(controller, job).compare);
  const pickedSet = $derived(new Set(picked));
  let editing = $state(false);
  let scroller = $state<HTMLDivElement>();

  const env = $derived(envStore.env(controller, job));
  const data = $derived(env.data);
  const link = $derived(data?.link);
  const cfg = $derived(envStore.configs[controller]);
  const presetName = $derived(cfg?.presets?.name || 'presets');
  const ownEnvs = $derived(!!cfg?.links[job]?.environments);
  const pair = $derived(picked.length === 2 && data ? picked : null);
  // Source commits the releases card's read named (the cache lacked them when the rows were read).
  const srcCommits = $derived(envStore.source(controller, job).data?.commits ?? {});

  let argoLive = $state<EnvLiveProvider | undefined>();
  const liveOf = $derived(live ?? argoLive);
  $effect(() => {
    const rows = data?.rows;
    if (live || !rows?.some((r) => r.argocd_app)) return;
    void import('../../argocd/argoLinks')
      .then((m) => m.argoEnvLive(rows))
      .then((f) => (argoLive = rows.some((r) => f(r)) ? f : undefined), () => {});
  });
  const openArgo = (app: string) => void import('../../argocd/argoLinks').then((m) => m.openInArgoCd(app));

  function pick(name: string): void {
    picked = togglePick(picked, name);
    setEnvViewState(controller, job, { compare: picked });
  }
  function refresh(): void {
    envStore.loadEnvs(controller, job, true);
    if (pair) envStore.loadCompare(controller, job, pair[0], pair[1], true);
  }

  // A deploy stage of the build on screen ended: git has moved, so read it again.
  // svelte-ignore state_referenced_locally
  let seen = { number, deploysEnded };
  $effect(() => {
    const now = { number, deploysEnded };
    if (now.number === seen.number && now.deploysEnded > seen.deploysEnded) untrack(refresh);
    seen = now;
  });

  // A deploy from anywhere moves git: the open table follows once a minute,
  // and at once when the job's link or the presets were saved elsewhere.
  const isPageActive = usePageActive();
  const pairAt = () => JSON.stringify(data?.rows.filter((r) => pickedSet.has(r.name)).map((r) => [r.name, r.version, r.commit?.sha]));
  async function follow(): Promise<boolean> {
    const [c, j, before] = [controller, job, pairAt()];
    const ok = await envStore.refreshEnvs(c, j);
    if (pair && c === controller && j === job && pairAt() !== before) envStore.loadCompare(c, j, pair[0], pair[1], true);
    return ok;
  }
  $effect(() => {
    void [controller, job];
    const p = untrack(() => pagePollWhileVisible(follow, { ms: 60_000, immediate: false }, isPageActive));
    return () => p.stop();
  });
  const cfgKey = $derived(cfg ? JSON.stringify([cfg.links[job], cfg.presets]) : '');
  let cfgSeen = '';
  $effect(() => {
    const now = cfgKey;
    if (cfgSeen && now !== cfgSeen) untrack(() => void follow());
    cfgSeen = now;
  });

  // Who approved each row's build: after the rows paint, one read per build.
  $effect(() => {
    const builds = (data?.rows ?? []).flatMap((r) => (r.build != null ? [r.build] : []));
    if (builds.length) untrack(() => envStore.loadApprovals(controller, job, builds));
  });

  onMount(() => {
    void envStore.loadConfig(controller);
    envStore.loadEnvs(controller, job);
    const node = scroller;
    if (!node) return;
    const restore = getEnvViewState(controller, job).scroll;
    void tick().then(() => (node.scrollTop = restore));
    const save = () => setEnvViewState(controller, job, { scroll: node.scrollTop });
    node.addEventListener('scroll', save, { passive: true });
    return () => node.removeEventListener('scroll', save);
  });
</script>

<div class="envtab" class:phone={viewport.isPhone} bind:this={scroller} data-testid="jk-env-tab">
  <div class="bar">
    {#if link}
      <span class="facts">
        <span class="lbl">Deploy repository</span> <code title={link.deploy_repo}>{link.deploy_repo}</code>
        <span class="lbl">environments</span> <code>{ownEnvs ? 'this job' : presetName} · {link.environments.length}</code>
        <span class="lbl">version from</span> <code>{link.version_key ? `${link.version_file} · ${link.version_key}` : 'commit subject'}</code>
      </span>
    {/if}
    <span class="spacer"></span>
    {#if data}<span class="dim" data-testid="jk-env-read-at">read <RelTime iso={data.read_at} />{#if env.loading}{' · refreshing…'}{/if}</span>{/if}
    <button type="button" class="btn" disabled={env.loading} onclick={refresh} data-testid="jk-env-refresh">
      <Icon name="refresh" size={13} /> {env.loading ? 'Reading…' : 'Refresh'}
    </button>
    <button type="button" class="btn" onclick={() => (editing = true)} data-testid="jk-env-edit">Edit link…</button>
  </div>

  <LoadState what="environments" loading={env.loading} error={env.error} empty={!data} onretry={() => envStore.loadEnvs(controller, job, true)}>
    {#if data}
      {#if viewport.isPhone}
        <div class="phone-head">
          <span>{data.rows.length} environments</span>
          <span class="dim">{picked.length === 2 ? '' : 'Pick two to compare'}</span>
        </div>
      {/if}
      <div class="table" class:phone={viewport.isPhone} class:with-live={!!liveOf} role="table" aria-label="Environments">
        {#if !viewport.isPhone}
          <div class="erow head" role="row">
            <span role="columnheader"><span class="sr-only">Compare</span></span>
            <span role="columnheader">Environment</span>
            <span role="columnheader">Version in git</span>
            <span role="columnheader">Build</span>
            <span role="columnheader">Changed</span>
            <span role="columnheader">Branch · path</span>
            <span role="columnheader">Commit</span>
            <span role="columnheader">By</span>
            {#if liveOf}<span role="columnheader">Live (Argo CD)</span>{/if}
          </div>
        {/if}
        {#each data.rows as r (r.name)}
          {@const on = pickedSet.has(r.name)}
          {@const state = liveOf?.(r)}
          {@const own = r.changed ?? r.commit}
          {@const who = changeBy({ ...r, source: r.source ?? srcCommits[r.source_commit ?? ''] })}
          {@const ok = r.build != null ? approvalFor(r.name, own?.date, envStore.approvalsOf(controller, job, r.build)) : null}
          <div class="erow" class:on role="row" data-env={r.name}>
            <span role="cell">
              <button type="button" class="pick" aria-pressed={on} aria-label="Compare {r.name}" title="Compare {r.name}" onclick={() => pick(r.name)}>
                <span class="dot">{#if on}<Icon name="check" size={12} />{/if}</span>
              </button>
            </span>
            <span role="cell" class="name">{r.name}</span>
            <span role="cell" class="mono ver" class:errcell={!r.version && !!r.error}>
              {#if r.version}{r.version}{:else if r.error}<span class="err" title={r.error}>{r.error}</span>{:else}—{/if}
            </span>
            <span role="cell" class="mono">
              {#if r.build != null && onpick}
                <button type="button" class="linkish" title="Open build #{r.build}" onclick={() => onpick?.(r.build!)}>#{r.build}</button>
              {:else if r.build != null}#{r.build}{/if}
            </span>
            <span role="cell" class="dim">{#if own}<RelTime iso={own.date} />{/if}</span>
            <span role="cell" class="mono loc">
              {#if r.web_url}
                <button type="button" class="linkish" title="Open {locationText(r)} on the git host" onclick={() => void openExternal(r.web_url)}>{locationText(r)}</button>
              {:else}<span title={locationText(r)}>{locationText(r)}</span>{/if}
            </span>
            <span role="cell" class="mono dim" title={own?.subject}>{shortSha(own?.sha)}</span>
            <span role="cell" class="by" data-testid="jk-env-by">
              {#if who}<span title={who.title}>{who.name}</span>{/if}
              {#if ok}<span class="dim" title={ok.title} data-testid="jk-env-approved">approved by {ok.by}</span>{/if}
            </span>
            {#if liveOf}
              <span role="cell">
                {#if state && r.argocd_app && !live}
                  {@const app = r.argocd_app}
                  <button type="button" class="linkish" title="Open {app} in Argo CD" onclick={() => openArgo(app)}><Badge tone={state.tone} label={state.label} /></button>
                {:else if state}<Badge tone={state.tone} label={state.label} />{/if}
              </span>
            {/if}
          </div>
        {/each}
      </div>

      <div class="cards">
        {#if pair}
          <EnvCompareCard {controller} {job} from={pair[0]} to={pair[1]} onswap={() => { picked = [pair[1], pair[0]]; setEnvViewState(controller, job, { compare: picked }); }} />
        {/if}
        {#if link?.source_repo}
          <div class="wide"><SourceRefs {controller} {job} repo={link.source_repo} saved={link.releases_filter} rows={data.rows} /></div>
        {/if}
      </div>
    {/if}
  </LoadState>
</div>

{#if editing}
  {#if LinkEditor.component}
    <LinkEditor.component {controller} {job} onclose={() => (editing = false)} />
  {/if}
{/if}

<style>
  .envtab {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 10px 14px 16px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .facts {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
  .facts code {
    max-inline-size: 28ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .lbl,
  .dim {
    color: var(--text-dim);
  }
  .spacer {
    flex: 1;
  }
  .table {
    display: flex;
    flex-direction: column;
    font-size: var(--fs-s);
  }
  /* Narrower than its columns (a build pane beside the jobs list): the table
     scrolls sideways in its own box, never the tab. Widths: the tracks' minimums + gaps + padding. */
  .table:not(.phone) {
    overflow-x: auto;
  }
  .table:not(.phone) .erow {
    min-inline-size: 856px;
  }
  .table.with-live:not(.phone) .erow {
    min-inline-size: 1014px;
  }
  .erow {
    display: grid;
    grid-template-columns: 28px minmax(90px, 1fr) minmax(140px, 1.4fr) 64px 84px minmax(160px, 1.6fr) 72px minmax(150px, 1.6fr);
    align-items: center;
    gap: 8px;
    min-block-size: 36px;
    padding-inline: 6px;
    border-block-end: 1px solid var(--border);
  }
  .with-live .erow {
    grid-template-columns: 28px minmax(90px, 1fr) minmax(140px, 1.4fr) 64px 84px minmax(160px, 1.6fr) 72px minmax(150px, 1.6fr) minmax(150px, 1.2fr);
  }
  /* A row without a version (so without a build) says why across both columns. */
  .table:not(.phone) .errcell {
    grid-column: 3 / 5;
  }
  .table:not(.phone) .errcell + span {
    display: none;
  }
  .erow > .errcell {
    white-space: normal;
  }
  .erow.head {
    color: var(--text-dim);
    font-size: var(--fs-xs);
    min-block-size: 28px;
  }
  .erow.on {
    background: var(--accent-soft);
  }
  .erow > span {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .name {
    font-weight: 600;
  }
  .erow > .by {
    display: flex;
    flex-direction: column;
  }
  .by > span {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .by > .dim {
    font-size: var(--fs-xs);
  }
  .err {
    color: var(--danger);
    font-family: inherit;
  }
  .pick {
    inline-size: 28px;
    block-size: 28px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    background: none;
    border: 0;
    padding: 0;
    cursor: pointer;
  }
  .dot {
    inline-size: 18px;
    block-size: 18px;
    border-radius: 50%;
    border: 1px solid var(--border-strong);
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }
  .pick[aria-pressed='true'] .dot {
    background: var(--accent-solid);
    border-color: var(--accent-solid);
    color: var(--accent-contrast);
  }
  .linkish {
    background: none;
    border: 0;
    padding: 0;
    font: inherit;
    color: var(--accent-text);
    cursor: pointer;
    max-inline-size: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .linkish:hover {
    text-decoration: underline;
  }
  .cards {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(min(100%, 420px), 1fr));
    gap: 12px;
    align-items: start;
  }
  .wide {
    grid-column: 1 / -1;
    min-width: 0;
  }
  .phone-head {
    display: flex;
    justify-content: space-between;
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: 0.06em;
  }
  /* Phone: stacked rows — pick, name, version, build · when; the location below. */
  .table.phone .erow {
    grid-template-columns: 44px 1fr auto;
    grid-template-areas:
      'pick name live'
      'pick ver live'
      'pick meta live'
      'pick loc loc'
      'pick by by';
    min-block-size: 64px;
    padding-block: 8px;
    row-gap: 2px;
  }
  .table.phone .erow > span:nth-child(1) {
    grid-area: pick;
    display: flex;
    justify-content: center;
  }
  .table.phone .pick {
    inline-size: 44px;
    block-size: 44px;
  }
  /* Phone: every control of the tab and its cards takes a finger (44 px). */
  .envtab.phone :global(:is(.btn, .input, .segmented button)),
  .table.phone .linkish {
    min-block-size: 44px;
    min-inline-size: 44px;
  }
  .table.phone .linkish {
    display: inline-flex;
    align-items: center;
  }
  .table.phone .dot {
    inline-size: 24px;
    block-size: 24px;
  }
  .table.phone .name {
    grid-area: name;
  }
  .table.phone .ver {
    grid-area: ver;
  }
  .table.phone .erow > span:nth-child(4),
  .table.phone .erow > span:nth-child(5) {
    grid-area: meta;
    display: inline;
  }
  .table.phone .erow > span:nth-child(5) {
    justify-self: end;
  }
  .table.phone .loc {
    grid-area: loc;
    font-size: var(--fs-xs);
  }
  .table.phone .erow > span:nth-child(7) {
    display: none;
  }
  .table.phone .by {
    grid-area: by;
    flex-direction: row;
    flex-wrap: wrap;
    column-gap: 6px;
    font-size: var(--fs-xs);
  }
  .table.phone .erow > span:nth-child(9) {
    grid-area: live;
  }
  .sr-only {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    overflow: hidden;
    clip-path: inset(50%);
  }
</style>
