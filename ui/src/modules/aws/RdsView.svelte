<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import type { BadgeTone } from '../../lib/status';
  import { sentenceCase } from '../../lib/labels';
  import Badge from '../../lib/components/Badge.svelte';
  // RDS (read-only): DB instances table (status pill, identifier, engine,
  // class, AZ / Multi-AZ, storage, endpoint, created) with a region switcher
  // and a right-side drawer (AwsDrawer) — Overview (key fields + tags),
  // Metrics (CloudWatch via MetricsPanel), Raw JSON. No start/stop/reboot by
  // design — the daemon has no RDS mutations either.
  import { onDestroy, untrack } from 'svelte';
  import { aws } from '../../lib/stores/aws.svelte';
  import { awsApi, isLoginRequired } from '../../lib/api/aws';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import JsonTree from '../../lib/components/JsonTree.svelte';
  import ViewToolbar from './ViewToolbar.svelte';
  import RegionPicker from './RegionPicker.svelte';
  import RegionErrors from './RegionErrors.svelte';
  import { ALL_REGIONS } from '../../lib/api/aws';
  import AwsDrawer from './AwsDrawer.svelte';
  import MetricsPanel from './MetricsPanel.svelte';
  import { AWS_COLLATOR, fmtAgo, fmtDate, awsErrorText } from './util';
  import { awsLoadText } from './loadText';
  import { awsRegional } from './regionalState.svelte';
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import { router } from '../../lib/router.svelte';
  import { RDS_PREFILL_STORAGE_KEY, rdsToConnectionPrefill } from './crossLinks';
  import type { AwsAccount, RdsInstance, RdsInstanceDetail } from '../../lib/api/types';

  interface Props {
    account: AwsAccount;
    onsignin: () => void;
  }
  let { account, onsignin }: Props = $props();

  // Remounted per account (AwsPage {#key}s on account+service).
  // svelte-ignore state_referenced_locally
  let region = $state(account.region);
  let filter = $state('');
  let auto = $state(false);
  let loading = $state(false);
  let error = $state('');
  $effect(() => { awsRegional.syncRevision(aws.accessRevision); });
  const instances = $derived(aws.rds[`${account.id}:${region}`] ?? null);
  const allRegions = $derived(region === ALL_REGIONS);
  const regionErrors = $derived(awsRegional.getErrors('rds', account.id, region));
  /** The region an instance lives in (rows of an "All regions" list carry it). */
  const rowRegion = (i: RdsInstance): string => i.region ?? region;

  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    const list = instances ?? [];
    if (!q) return list;
    return list.filter((i) =>
      [i.identifier, i.engine, i.engine_version, i.class, i.az, i.endpoint, i.db_name, i.status, ...Object.values(i.tags ?? {})]
        .filter(Boolean)
        .some((v) => String(v).toLowerCase().includes(q)),
    );
  });

  // Region-scoped, latest-wins: a slow region-A reply (or error) that lands
  // after a switch to B must not overwrite B's error or end B's spinner.
  let loadSeq = 0;
  async function load(): Promise<void> {
    const seq = ++loadSeq;
    const rg = region;
    const rev = aws.accessRevision;
    loading = true;
    try {
      const r = await awsApi.rdsInstances(account.id, rg || undefined, undefined, aws.inventorySignal(account.id));
      if (seq !== loadSeq || rev !== aws.accessRevision) return;
      aws.rds = { ...aws.rds, [`${account.id}:${rg}`]: r.instances };
      awsRegional.setErrors('rds', account.id, rg, r.region_errors);
      error = '';
    } catch (e) {
      if (seq !== loadSeq) return;
      error = awsLoadText(e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }

  $effect(() => {
    void region;
    untrack(() => {
      void aws.loadRegions();
      void load();
    });
  });

  // Detail drawer.
  type DrawerTab = 'overview' | 'metrics' | 'raw';
  const DRAWER_TABS: { id: DrawerTab; label: string }[] = [
    { id: 'overview', label: 'Overview' },
    { id: 'metrics', label: 'Metrics' },
    { id: 'raw', label: 'Raw JSON' },
  ];
  let drawerTab = $state<DrawerTab>('overview');
  let detail = $state.raw<{ inst: RdsInstance; full: RdsInstanceDetail | null; error: string } | null>(null);
  const drawerInst = $derived.by(() => {
    const d = detail;
    if (!d) return null;
    return instances?.find((i) => i.identifier === d.inst.identifier && rowRegion(i) === d.inst.region) ?? d.inst;
  });

  function statusTone(status: string): BadgeTone {
    if (status === 'available') return 'ok';
    if (status === 'failed' || status === 'inaccessible-encryption-credentials' || status === 'storage-full') return 'bad';
    if (status === 'stopped' || status === 'deleting') return 'neutral';
    return 'warn';
  }

  let detailRequest = 0;
  function dispose(): void {
    loadSeq++;
    detailRequest++;
  }
  onDestroy(dispose);
  async function openDetail(i: RdsInstance): Promise<void> {
    const request = ++detailRequest;
    const inst = { ...i, region: rowRegion(i) };
    if (detail?.inst.identifier !== inst.identifier || detail.inst.region !== inst.region) drawerTab = 'overview';
    detail = { inst, full: null, error: '' };
    try {
      const full = await awsApi.rdsInstance(account.id, inst.identifier, inst.region);
      if (request === detailRequest && detail) detail = { inst, full, error: '' };
    } catch (e) {
      if (request === detailRequest && detail)
        detail = { inst, full: null, error: awsLoadText(e) };
    }
  }

  async function copy(text: string, what: string): Promise<void> {
    try {
      await copyTextOrThrow(text);
      toasts.success(`Copied ${what}`);
    } catch {
      toasts.error('Couldn’t copy', 'The clipboard isn’t available here. Select the text and copy it manually.');
    }
  }

  function endpointOf(i: RdsInstance): string {
    if (!i.endpoint) return '';
    return i.port ? `${i.endpoint}:${i.port}` : i.endpoint;
  }

  function openInConnections(i: RdsInstance): void {
    const prefill = rdsToConnectionPrefill(i, account.environment);
    if (!prefill) return;
    try {
      sessionStorage.setItem(RDS_PREFILL_STORAGE_KEY, JSON.stringify(prefill));
    } catch {
      toasts.error('Couldn’t prepare the connection form', 'Copy the RDS endpoint and add the connection manually.');
      return;
    }
    router.go('database');
  }

  function menu(e: MouseEvent | KeyboardEvent, i: RdsInstance): void {
    const prefill = rdsToConnectionPrefill(i, account.environment);
    ctxMenu.show(e, [
      { label: 'Details', icon: 'info', action: () => void openDetail(i) },
      { label: 'Metrics', icon: 'chart', action: () => { void openDetail(i); drawerTab = 'metrics'; } },
      { label: 'Copy identifier', icon: 'copy', action: () => void copy(i.identifier, 'identifier') },
      ...(i.endpoint ? [{ label: `Copy endpoint ${endpointOf(i)}`, icon: 'copy', action: () => void copy(endpointOf(i), 'endpoint') }] : []),
      ...(prefill ? [{ separator: true }, { label: 'Open in Connections…', icon: 'db', action: () => openInConnections(i) }] : []),
    ]);
  }

  const loginNeeded = $derived(isLoginRequired(new Error(error)));
  const counts = $derived.by(() => {
    const c: Record<string, number> = {};
    for (const i of instances ?? []) c[i.status] = (c[i.status] ?? 0) + 1;
    return c;
  });
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  // Window large multi-region RDS instance tables.
  const tw = new TableWindow();
  let wrapEl = $state<HTMLDivElement | null>(null);
  const win = $derived(tw.range(shown.length));
  const rowsWindow = $derived(shown.slice(win.start, win.end));
  $effect(() => { void rowsWindow; tw.measure(wrapEl); });
  $effect(() => { void region; void filter; tw.reset(wrapEl); });
  const detailError = $derived(detail?.error ?? '');
  $effect(() => { if (detailError) announce(`Couldn’t load the DB instance details. ${awsErrorText(detailError)}`, { assertive: true }); });
</script>

<ViewToolbar
  title="RDS"
  subtitle={instances ? `${instances.length} instances · ${counts.available ?? 0} available` : ''}
  bind:filter
  filterPlaceholder="Filter identifier, engine, endpoint, tag…"
  {loading}
  bind:auto
  {region}
  onrefresh={load}
>
  <RegionPicker {account} service="rds" bind:region allowAll />
</ViewToolbar>

<div class="body">
<div class="tbl-wrap" class:windowed={tw.active(shown.length)} bind:this={wrapEl} bind:clientHeight={tw.viewH} onscroll={tw.onscroll}>
  <RegionErrors errors={regionErrors} />
  {#if loading && !instances}
    <div class="pad"><Skeleton rows={8} label="RDS instances" /></div>
  {:else if error}
    <LoadState what="DB instances" error={awsErrorText(error)} empty onretry={() => void load()}>{#snippet errorActions()}{#if loginNeeded}<button class="btn primary" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
  {:else if shown.length === 0}
    <EmptyState icon="db" title={filter ? 'No matching instances' : allRegions ? 'No DB instances in any enabled region' : `No DB instances in ${region}`} />
  {:else}
    <table class="tbl">
      <thead>
        <tr>
          <th>Status</th><th>Identifier</th>{#if allRegions}<th>Region</th>{/if}<th class="hide-sm">Engine</th><th class="hide-sm">Class</th><th class="hide-md">AZ</th>
          <th class="hide-md num">Storage</th><th class="hide-md">Endpoint</th><th class="hide-md">Created</th><th class="act"></th>
        </tr>
      </thead>
      <tbody>
        {#if win.top}<tr class="tw-spacer" aria-hidden="true"><td colspan={allRegions ? 10 : 9} style="height:{win.top}px"></td></tr>{/if}
        {#each rowsWindow as i (`${i.region ?? ''}/${i.identifier}`)}
          <tr use:rowMenu
            class="trow"
            class:sel={detail?.inst.identifier === i.identifier && detail.inst.region === rowRegion(i)}
            tabindex="0"
            onclick={() => void openDetail(i)}
            onkeydown={(e) => { if (e.target === e.currentTarget && e.key === 'Enter') { e.preventDefault(); void openDetail(i); } }}
            oncontextmenu={(e) => menu(e, i)}
          >
            <td><Badge tone={statusTone(i.status)} label={sentenceCase(i.status)} /></td>
            <td class="strong mono" title={i.identifier}>{i.identifier}</td>
            {#if allRegions}<td class="mono">{i.region ?? '—'}</td>{/if}
            <td class="hide-sm">{i.engine ?? '—'}{#if i.engine_version}<span class="dim"> {i.engine_version}</span>{/if}</td>
            <td class="mono hide-sm">{i.class ?? '—'}</td>
            <td class="mono hide-md">{i.az ?? '—'}{#if i.multi_az}{' '}<Badge tone="accent" label="Multi-AZ" />{/if}</td>
            <td class="mono hide-md num">{i.storage_gb != null ? `${i.storage_gb} GB` : '—'}</td>
            <td class="mono hide-md" title={endpointOf(i)}>{endpointOf(i) || '—'}</td>
            <td class="dim hide-md" title={fmtDate(i.created)}>{fmtAgo(i.created)}</td>
            <td class="act">
              <button class="icon-btn" onclick={(e) => menu(e, i)} aria-label={`Actions for ${i.identifier}`} title="Actions"><Icon name="more" size={14} /></button>
            </td>
          </tr>
        {/each}
        {#if win.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan={allRegions ? 10 : 9} style="height:{win.bottom}px"></td></tr>{/if}
      </tbody>
    </table>
  {/if}
</div>

{#if detail && drawerInst}
  {@const d = detail}
  {@const inst = drawerInst}
  <AwsDrawer
    kind="db instance"
    name={inst.identifier}
    id={endpointOf(inst)}
    status={inst.status}
    statusTone={statusTone(inst.status)}
    tabs={DRAWER_TABS}
    tab={drawerTab}
    ontab={(t) => (drawerTab = t as DrawerTab)}
    onclose={() => (detail = null)}
  >
    {#if drawerTab === 'overview'}
      {@const connPrefill = rdsToConnectionPrefill(inst, account.environment)}
      <div class="dt">
        <div class="logs-link">
          {#if connPrefill}
            <button class="btn small" onclick={() => openInConnections(inst)} title="Open the new-connection form pre-filled with this RDS instance’s engine, host, port and database"><Icon name="db" size={12} /> Open in Connections…</button>
          {/if}
          <button class="btn small" onclick={() => router.go(`aws/${account.id}/logs/${encodeURIComponent(`/aws/rds/instance/${inst.identifier}/`)}/${encodeURIComponent(rowRegion(inst))}`)} title="Open this instance’s exported log groups in CloudWatch Logs (needs log exports enabled)"><Icon name="text" size={12} /> Logs</button>
        </div>
        <dl class="kv">
          <dt>Identifier</dt>
          <dd class="mono cp-dd"><span>{inst.identifier}</span><button type="button" class="icon-btn" onclick={() => void copy(inst.identifier, 'identifier')} aria-label="Copy identifier" title="Copy identifier"><Icon name="copy" size={12} /></button></dd>
          <dt>Engine</dt><dd>{inst.engine ?? '—'} {inst.engine_version ?? ''}</dd>
          <dt>Class</dt><dd class="mono">{inst.class ?? '—'}</dd>
          <dt>AZ</dt><dd class="mono">{inst.az ?? '—'}{#if inst.multi_az} <Badge tone="accent" label="Multi-AZ" />{/if}</dd>
          <dt>Storage</dt><dd>{inst.storage_gb != null ? `${inst.storage_gb} GB` : '—'}{#if inst.storage_type} <span class="dim">({inst.storage_type})</span>{/if}</dd>
          <dt>Endpoint</dt>
          <dd class="mono cp-dd"><span>{endpointOf(inst) || '—'}</span>{#if inst.endpoint}<button type="button" class="icon-btn" onclick={() => void copy(endpointOf(inst), 'endpoint')} aria-label="Copy endpoint" title="Copy endpoint"><Icon name="copy" size={12} /></button>{/if}</dd>
          <dt>DB name</dt><dd class="mono">{inst.db_name ?? '—'}</dd>
          <dt>Master user</dt><dd class="mono">{inst.master_username ?? '—'}</dd>
          <dt>Public</dt><dd>{inst.publicly_accessible ? 'yes' : 'no'}</dd>
          <dt>Created</dt><dd>{fmtDate(inst.created)} <span class="dim">({fmtAgo(inst.created)})</span></dd>
        </dl>
        <h3>Tags</h3>
        {#if Object.keys(inst.tags ?? {}).length === 0}
          <p class="dim">No tags.</p>
        {:else}
          <div class="tags">
            {#each Object.entries(inst.tags).sort(([a], [b]) => AWS_COLLATOR.compare(a, b)) as [k, v] (k)}
              <span class="kv" title={`${k}=${v}`}><strong>{k}</strong>={v}</span>
            {/each}
          </div>
        {/if}
      </div>
    {:else if drawerTab === 'metrics'}
      {#key `${account.id}/${rowRegion(inst)}/${inst.identifier}`}
        <MetricsPanel accountId={account.id} namespace="AWS/RDS" dimValue={inst.identifier} region={rowRegion(inst)} {onsignin} />
      {/key}
    {:else}
      <div class="dt">
        {#if d.error}
          <p class="err">{awsErrorText(d.error)}</p>
        {:else if !d.full}
          <Skeleton rows={5} />
        {:else}
          <div class="raw mono"><JsonTree value={d.full.raw} /></div>
        {/if}
      </div>
    {/if}
  </AwsDrawer>
{/if}
</div>

<style>
  .logs-link {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
    flex-wrap: wrap;
  }
  .pad {
    padding: 12px;
  }
  .body {
    flex: 1;
    min-height: 0;
    display: flex;
    overflow: hidden;
  }
  .tbl-wrap {
    flex: 1;
    min-width: 0;
    min-height: 0;
    overflow: auto;
  }
  .tbl {
    width: 100%;
    /* With the drawer open the pane gets narrow; keep the columns readable
       and let .tbl-wrap scroll sideways instead of squeezing every cell. */
    min-width: 820px;
    border-collapse: collapse;
    font-size: var(--fs-m);
  }
  .tbl th {
    position: sticky;
    top: 0;
    z-index: 1;
    background: var(--surface);
    text-align: start;
    font-weight: 600;
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
  }
  .tbl td {
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    max-width: 260px;
  }
  .tbl .num {
    text-align: end;
  }
  .tbl .act {
    width: 32px;
    text-align: end;
  }
  .trow {
    cursor: pointer;
  }
  .trow:hover,
  .trow:focus-visible {
    background: var(--hover);
    outline: none;
  }
  .trow.sel {
    background: var(--accent-soft);
  }
  .strong {
    font-weight: 500;
  }
  .dim {
    color: var(--text-dim);
  }
  .err {
    color: var(--danger);
  }
  /* key=value metadata, not a status Badge: it must truncate a long value
     inside the drawer, which a Badge chip never does. */
  .kv {
    font-size: var(--fs-s);
    padding: 2px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
    color: var(--text);
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .dt {
    display: flex;
    flex-direction: column;
    gap: 10px;
    font-size: var(--fs-m);
    padding: 12px 14px;
  }
  .kv {
    display: grid;
    grid-template-columns: auto 1fr;
    gap: 4px 12px;
    margin: 0;
  }
  .kv dt {
    color: var(--text-dim);
  }
  .kv dd {
    margin: 0;
    word-break: break-all;
  }
  .cp-dd {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  h3 {
    margin: 6px 0 0;
    font-size: var(--fs-s);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .tags {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
  }
  .raw {
    font-size: var(--fs-s);
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 8px;
    background: var(--bg);
  }
  @media (max-width: 1024px) {
    .hide-md {
      display: none;
    }
  }
  @media (max-width: 640px) {
    .hide-sm {
      display: none;
    }
  }
</style>
