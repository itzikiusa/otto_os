<script lang="ts">
  import { stoppedAttachments } from './operations';
  import { announce } from '../../lib/announce.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import type { BadgeTone } from '../../lib/status';
  import { sentenceCase } from '../../lib/labels';
  import Badge from '../../lib/components/Badge.svelte';
  import { toastError } from '../../lib/toastError';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  // EC2: instances table (state pill, name, id, type, AZ, IPs, launch) with a
  // state filter + region switcher; row actions start/stop/reboot [Edit] — stop
  // and reboot need the instance id typed; a right-side drawer (AwsDrawer,
  // same look as the Kubernetes ResourceDrawer) shows Overview (key fields +
  // tags), Metrics (CloudWatch via MetricsPanel) and Raw JSON via JsonTree.
  import { onDestroy, untrack } from 'svelte';
  import { aws } from '../../lib/stores/aws.svelte';
  import { api, isAbortError } from '../../lib/api/client';
  import { awsApi, isLoginRequired } from '../../lib/api/aws';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { confirmProd } from '../../lib/confirmProd';
  import { toasts } from '../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import JsonTree from '../../lib/components/JsonTree.svelte';
  import ViewToolbar from './ViewToolbar.svelte';
  import AwsDrawer from './AwsDrawer.svelte';
  import MetricsPanel from './MetricsPanel.svelte';
  import RegionPicker from './RegionPicker.svelte';
  import RegionErrors from './RegionErrors.svelte';
  import { ALL_REGIONS } from '../../lib/api/aws';
  import { AWS_COLLATOR, fmtAgo, fmtDate, awsErrorText } from './util';
  import { awsLoadText } from './loadText';
  import { awsRegional, regionalEmptyPage } from './regionalState.svelte';
  import { TableWindow } from '../../lib/tableWindow.svelte';
  import type { AwsAccount, AwsRegionError, Ec2Action, Ec2Instance, Ec2InstanceDetail } from '../../lib/api/types';

  interface Props {
    account: AwsAccount;
    onsignin: () => void;
  }
  let { account, onsignin }: Props = $props();

  $effect(() => { void resourceAccess.load('aws_account', account.id); });
  const canStart = $derived(resourceAccess.can('aws_account', account.id, 'ec2_start', 'aws_ec2', 'edit'));
  const canStop = $derived(resourceAccess.can('aws_account', account.id, 'ec2_stop', 'aws_ec2', 'edit'));
  const canReboot = $derived(resourceAccess.can('aws_account', account.id, 'ec2_reboot', 'aws_ec2', 'edit'));
  const canEdit = $derived(canStart || canStop || canReboot);
  const STATES = ['pending', 'running', 'stopping', 'stopped', 'shutting-down', 'terminated'];

  // The view is remounted per account (AwsPage {#key}s on account+service), so
  // seeding the region from the initial account is intentional.
  // svelte-ignore state_referenced_locally
  let region = $state(account.region);
  let stateFilter = $state('');
  let filter = $state('');
  let auto = $state(false);
  let loading = $state(false);
  let error = $state('');
  let moreError = $state('');
  $effect(() => { awsRegional.syncRevision(aws.accessRevision); });
  const instances = $derived(aws.ec2[`${account.id}:${region}`] ?? null);
  const allRegions = $derived(region === ALL_REGIONS);
  const regionErrors = $derived(awsRegional.getErrors('ec2', account.id, region));
  const nextToken = $derived(awsRegional.getNextToken('ec2', account.id, region));
  /** The region a row lives in (rows of an "All regions" list carry it). */
  const rowRegion = (i: Ec2Instance): string => i.region ?? region;

  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    let list = instances ?? [];
    if (stateFilter) list = list.filter((i) => i.state === stateFilter);
    if (q)
      list = list.filter((i) =>
        [i.name, i.instance_id, i.type, i.private_ip, i.public_ip, i.az, ...Object.values(i.tags ?? {})]
          .filter(Boolean)
          .some((v) => String(v).toLowerCase().includes(q)),
      );
    return list;
  });

  // Region-scoped, latest-wins: a slow region-A reply (or error) that lands
  // after a switch to B must not overwrite B's error or end B's spinner.
  let loadSeq = 0;
  let disposed = false;
  async function load(more = false, afterAction = false): Promise<void> {
    if (disposed) return;
    const seq = ++loadSeq;
    const rg = region;
    const rev = aws.accessRevision;
    loading = true;
    moreError = '';
    try {
      const qs = new URLSearchParams();
      if (rg) qs.set('region', rg);
      if (rg !== ALL_REGIONS) {
        qs.set('max', '200');
        const tok = more ? awsRegional.getNextToken('ec2', account.id, rg) : null;
        if (tok) qs.set('token', tok);
      }
      const r = await api.get<{
        instances: Ec2Instance[];
        region_errors?: AwsRegionError[];
        next_token?: string | null;
      }>(`/aws/accounts/${encodeURIComponent(account.id)}/ec2/instances?${qs}`, aws.inventorySignal(account.id), { noDedupe: afterAction });
      if (seq !== loadSeq || rev !== aws.accessRevision) return;
      const key = `${account.id}:${rg}`;
      const prev = more ? (aws.ec2[key] ?? []) : [];
      aws.ec2 = { ...aws.ec2, [key]: more ? prev.concat(r.instances) : r.instances };
      awsRegional.setErrors('ec2', account.id, rg, r.region_errors);
      awsRegional.setNextToken('ec2', account.id, rg, r.next_token ?? null);
      error = '';
      moreError = '';
    } catch (e) {
      if (seq !== loadSeq) return;
      if (more) moreError = awsLoadText(e);
      else error = awsLoadText(e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }

  // Load when the region changes (and on mount); `region` is the only dep.
  $effect(() => {
    void region;
    detail = null;
    untrack(() => {
      void aws.loadRegions();
      void load();
    });
  });

  // Actions in flight per instance (disables its row buttons).
  let busy = $state.raw<Record<string, boolean>>({});

  async function act(i: Ec2Instance, action: Ec2Action): Promise<void> {
    if (!resourceAccess.can('aws_account', account.id, `ec2_${action}`, 'aws_ec2', 'edit')) return;
    // Approval belongs to the target shown in the sheet, even if navigation or
    // a region change occurs before it resolves.
    const { id: accountId, target_revision: revision } = account;
    const targetRegion = rowRegion(i);
    const label = i.name ? `${i.name} (${i.instance_id})` : i.instance_id;
    const verb = action === 'start' ? 'Start' : action === 'stop' ? 'Stop' : 'Reboot';
    const ok = await confirmProd({
      env: account.environment,
      verb,
      title: `${verb} instance`,
      where: `EC2 ${label} · ${account.name}${account.identity ? ` · ${account.identity.account} · ${account.identity.arn}` : ''} · ${targetRegion}`,
      // Start is reversible; stop / reboot interrupt a running host, so type the id.
      typed: action === 'start' ? undefined : i.instance_id,
      danger: action !== 'start',
    });
    if (!ok) return;
    busy = { ...busy, [i.instance_id]: true };
    try {
      const r = await awsApi.ec2Action(accountId, i.instance_id, action, targetRegion, ...(revision ? [revision] : []));
      toasts.success(`${verb} sent`, `${i.instance_id}: ${r.previous_state} → ${r.current_state}`);
      await load(false, true);
    } catch (e) {
      toastError(`Couldn’t ${action} ${label}`, e);
    } finally {
      busy = { ...busy, [i.instance_id]: false };
    }
  }

  /** Why a drawer power button is disabled (undefined when it isn't). */
  function powerHint(allowed: boolean, i: Ec2Instance, needs: 'stopped' | 'running'): string | undefined {
    if (!allowed) return 'You don’t have permission for this action on this account';
    if (busy[i.instance_id]) return 'An action is already in flight';
    if (i.state !== needs) return `Only available while the instance is ${needs} (it is ${i.state})`;
    return undefined;
  }

  // Detail drawer. The drawer's `inst` is refreshed from the list after a
  // power action so the state pill follows the instance.
  type DrawerTab = 'overview' | 'metrics' | 'raw';
  const DRAWER_TABS: { id: DrawerTab; label: string }[] = [
    { id: 'overview', label: 'Overview' },
    { id: 'metrics', label: 'Metrics' },
    { id: 'raw', label: 'Raw JSON' },
  ];
  let drawerTab = $state<DrawerTab>('overview');
  let detail = $state.raw<{ inst: Ec2Instance; full: Ec2InstanceDetail | null; error: string } | null>(null);
  const drawerInst = $derived.by(() => {
    const d = detail;
    if (!d) return null;
    return instances?.find((i) => i.instance_id === d.inst.instance_id && rowRegion(i) === rowRegion(d.inst)) ?? d.inst;
  });
  function stateTone(state: string): BadgeTone {
    if (state === 'running') return 'ok';
    if (state === 'terminated') return 'bad';
    if (state === 'pending' || state === 'stopping' || state === 'shutting-down') return 'warn';
    return 'neutral';
  }
  let detailCtrl: AbortController | null = null;
  function dispose(): void {
    disposed = true;
    loadSeq++;
    detailCtrl?.abort();
  }
  onDestroy(dispose);
  async function openDetail(i: Ec2Instance): Promise<void> {
    if (detail?.inst.instance_id !== i.instance_id) drawerTab = 'overview';
    detailCtrl?.abort();
    const ac = new AbortController();
    detailCtrl = ac;
    detail = { inst: i, full: null, error: '' };
    const rg = rowRegion(i);
    try {
      const url = `/aws/accounts/${encodeURIComponent(account.id)}/ec2/instances/${encodeURIComponent(i.instance_id)}${rg ? `?region=${encodeURIComponent(rg)}` : ''}`;
      const d = await api.get<Ec2InstanceDetail>(url, ac.signal);
      if (ac.signal.aborted) return;
      if (detail?.inst.instance_id === i.instance_id) detail = { inst: i, full: d, error: '' };
    } catch (e) {
      if (ac.signal.aborted || isAbortError(e)) return;
      if (detail?.inst.instance_id === i.instance_id)
        detail = { inst: i, full: null, error: awsLoadText(e) };
    } finally {
      if (detailCtrl === ac) detailCtrl = null;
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

  function menu(e: MouseEvent | KeyboardEvent, i: Ec2Instance): void {
    const stopped = i.state === 'stopped';
    const running = i.state === 'running';
    ctxMenu.show(e, [
      { label: 'Details', icon: 'info', action: () => void openDetail(i) },
      { label: 'Copy instance id', icon: 'copy', action: () => void copy(i.instance_id, 'instance id') },
      ...(i.private_ip ? [{ label: `Copy private IP ${i.private_ip}`, icon: 'copy', action: () => void copy(i.private_ip!, 'IP') }] : []),
      ...(i.public_ip ? [{ label: `Copy public IP ${i.public_ip}`, icon: 'copy', action: () => void copy(i.public_ip!, 'IP') }] : []),
      ...(canEdit
        ? [
            { separator: true },
            { label: 'Start…', icon: 'play', disabled: !canStart || !stopped, action: () => void act(i, 'start') },
            { label: 'Reboot…', icon: 'refresh', disabled: !canReboot || !running, action: () => void act(i, 'reboot') },
            { label: 'Stop…', icon: 'stop', danger: true, disabled: !canStop || !running, action: () => void act(i, 'stop') },
          ]
        : []),
    ]);
  }

  const loginNeeded = $derived(isLoginRequired(new Error(error)));
  const counts = $derived.by(() => {
    const c: Record<string, number> = {};
    for (const i of instances ?? []) c[i.state] = (c[i.state] ?? 0) + 1;
    return c;
  });
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  // Window large multi-region instance tables.
  const tw = new TableWindow();
  let wrapEl = $state<HTMLDivElement | null>(null);
  const win = $derived(tw.range(shown.length));
  const rowsWindow = $derived(shown.slice(win.start, win.end));
  $effect(() => { void rowsWindow; tw.measure(wrapEl); });
  $effect(() => { void region; void filter; void stateFilter; tw.reset(wrapEl); });
  const detailError = $derived(detail?.error ?? '');
  $effect(() => { if (detailError) announce(`Couldn’t load the instance details. ${awsErrorText(detailError)}`, { assertive: true }); });
</script>

<ViewToolbar
  title="EC2"
  subtitle={instances ? `${instances.length} ${instances.length === 1 ? 'instance' : 'instances'} · ${counts.running ?? 0} running` : ''}
  bind:filter
  filterPlaceholder="Filter name, id, IP, tag…"
  {loading}
  bind:auto
  {region}
  onrefresh={() => load(false)}
>
  <RegionPicker {account} service="ec2" bind:region allowAll />
  <label class="sel">
    <span class="lbl">State</span>
    <select bind:value={stateFilter} aria-label="State filter">
      <option value="">all</option>
      {#each STATES as s (s)}<option value={s}>{s}{counts[s] ? ` (${counts[s]})` : ''}</option>{/each}
    </select>
  </label>
</ViewToolbar>

<div class="body">
<div class="tbl-wrap" class:windowed={tw.active(shown.length)} bind:this={wrapEl} bind:clientHeight={tw.viewH} onscroll={tw.onscroll}>
  <RegionErrors errors={regionErrors} />
  {#if loading && !instances}
    <div class="pad"><Skeleton rows={8} label="EC2 instances" /></div>
  {:else if error}
    <LoadState what="instances" error={awsErrorText(error)} empty onretry={() => void load()}>{#snippet errorActions()}{#if loginNeeded}<button class="btn primary" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
  {:else if shown.length === 0}
    {@const page = regionalEmptyPage(nextToken, allRegions, moreError)}
    {#if page === 'retry'}
      <LoadState what="more instances" error={awsErrorText(moreError)} empty onretry={() => void load(true)} />
    {:else}
      {@const more = page === 'more'}
      <EmptyState
        icon="box"
        title={filter || stateFilter ? 'No matching instances' : more ? 'No instances on this page' : allRegions ? 'No instances in any enabled region' : `No instances in ${region}`}
        body={more ? 'More pages are available in this region.' : undefined}
        actionLabel={more ? (loading ? 'Loading more instances…' : 'Load more instances') : undefined}
        onaction={more ? () => void load(true) : undefined}
        actionKind="secondary"
      />
    {/if}
  {:else}
    <table class="tbl">
      <thead>
        <tr>
          <th>State</th><th>Name</th><th>Instance</th>{#if allRegions}<th>Region</th>{/if}<th class="hide-sm">Type</th><th class="hide-sm">AZ</th>
          <th class="hide-md">Private IP</th><th class="hide-md">Public IP</th><th class="hide-md">Launched</th><th class="act"></th>
        </tr>
      </thead>
      <tbody>
        {#if win.top}<tr class="tw-spacer" aria-hidden="true"><td colspan={allRegions ? 10 : 9} style="height:{win.top}px"></td></tr>{/if}
        {#each rowsWindow as i (`${i.region ?? ''}/${i.instance_id}`)}
          <tr use:rowMenu
            class="trow"
            class:sel={detail?.inst.instance_id === i.instance_id}
            tabindex="0"
            onclick={() => void openDetail(i)}
            onkeydown={(e) => { if (e.target === e.currentTarget && e.key === 'Enter') { e.preventDefault(); void openDetail(i); } }}
            oncontextmenu={(e) => menu(e, i)}
          >
            <td><Badge tone={stateTone(i.state)} label={sentenceCase(i.state)} /></td>
            <td class="strong" title={i.name ?? ''}>{i.name ?? '—'}</td>
            <td class="mono">{i.instance_id}</td>
            {#if allRegions}<td class="mono">{i.region ?? '—'}</td>{/if}
            <td class="mono hide-sm">{i.type}</td>
            <td class="mono hide-sm">{i.az ?? '—'}</td>
            <td class="mono hide-md">{i.private_ip ?? '—'}</td>
            <td class="mono hide-md">{i.public_ip ?? '—'}</td>
            <td class="dim hide-md" title={fmtDate(i.launch_time)}>{fmtAgo(i.launch_time)}</td>
            <td class="act">
              <button class="icon-btn" onclick={(e) => menu(e, i)} aria-label={`Actions for ${i.instance_id}`} title="Actions" disabled={busy[i.instance_id]}><Icon name="more" size={14} /></button>
            </td>
          </tr>
        {/each}
        {#if win.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan={allRegions ? 10 : 9} style="height:{win.bottom}px"></td></tr>{/if}
      </tbody>
    </table>
    {#if moreError}
      <div class="more-row">
        <LoadState variant="compact" what="more instances" error={awsErrorText(moreError)} empty={false} onretry={() => void load(true)} />
      </div>
    {:else if nextToken && !allRegions}
      <div class="more-row">
        <button class="btn" onclick={() => void load(true)} disabled={loading}>{loading ? 'Loading more instances…' : 'Load more instances'}</button>
      </div>
    {/if}
  {/if}
</div>

{#if detail && drawerInst}
  {@const d = detail}
  {@const inst = drawerInst}
  <AwsDrawer
    kind="instance"
    name={inst.name ?? inst.instance_id}
    id={inst.instance_id}
    status={inst.state}
    statusTone={stateTone(inst.state)}
    tabs={DRAWER_TABS}
    tab={drawerTab}
    ontab={(t) => (drawerTab = t as DrawerTab)}
    onclose={() => (detail = null)}
  >
    {#if drawerTab === 'overview'}
      <div class="dt">
        <div class="dt-top">
          <span class="mono">{inst.type}</span>
          <span class="mono dim">{inst.az ?? ''}</span>
          {#if canEdit}
            <span class="spacer"></span>
            <button class="btn small" onclick={() => void act(inst, 'start')} disabled={!canStart || inst.state !== 'stopped' || busy[inst.instance_id]} title={powerHint(canStart, inst, 'stopped')}><Icon name="play" size={12} /> Start</button>
            <button class="btn small" onclick={() => void act(inst, 'reboot')} disabled={!canReboot || inst.state !== 'running' || busy[inst.instance_id]} title={powerHint(canReboot, inst, 'running')}><Icon name="refresh" size={12} /> Reboot</button>
            <button class="btn small danger" onclick={() => void act(inst, 'stop')} disabled={!canStop || inst.state !== 'running' || busy[inst.instance_id]} title={powerHint(canStop, inst, 'running')}><Icon name="x" size={12} /> Stop</button>
          {/if}
        </div>
        <dl class="kv">
          <dt>Instance id</dt>
          <dd class="mono cp-dd"><span>{inst.instance_id}</span><button type="button" class="icon-btn" onclick={() => void copy(inst.instance_id, 'instance id')} aria-label="Copy instance id" title="Copy instance id"><Icon name="copy" size={12} /></button></dd>
          <dt>Auto Scaling</dt><dd>{inst.tags?.['aws:autoscaling:groupName'] || 'No group tag'}</dd>
          {#if d.full}
            <dt>Termination protection</dt>
            <dd>{d.full.termination_protection == null ? 'Unavailable' : d.full.termination_protection ? 'On' : 'Off'}</dd>
            <dt>Status checks</dt>
            <dd>Instance · {d.full.instance_check || 'unavailable'} · System · {d.full.system_check || 'unavailable'}
              {#if d.full.instance_check === 'impaired' || d.full.system_check === 'impaired'}
                <button class="btn small" onclick={() => drawerTab = 'metrics'}>View failure metrics</button>
              {/if}
            </dd>
            {#if inst.state === 'stopped'}
              {@const attached = stoppedAttachments(d.full.raw)}
              {#if attached.length}
                <dt>Still attached</dt>
                <dd>{attached.join(', ')} · EBS storage and allocated public IPv4 addresses can still incur charges while stopped.</dd>
              {/if}
            {/if}
          {:else}
            <dt>Protection and checks</dt>
            <dd><LoadState what="instance protection and checks" variant="compact" error={d.error ? awsErrorText(d.error) : null} loading={!d.error} empty onretry={() => void openDetail(inst)} /></dd>
          {/if}
          <dt>Type</dt><dd class="mono">{inst.type}</dd>
          <dt>AZ</dt><dd class="mono">{inst.az ?? '—'}</dd>
          <dt>Private IP</dt>
          <dd class="mono cp-dd"><span>{inst.private_ip ?? '—'}</span>{#if inst.private_ip}<button type="button" class="icon-btn" onclick={() => void copy(inst.private_ip!, 'private IP')} aria-label="Copy private IP" title="Copy private IP"><Icon name="copy" size={12} /></button>{/if}</dd>
          <dt>Public IP</dt>
          <dd class="mono cp-dd"><span>{inst.public_ip ?? '—'}</span>{#if inst.public_ip}<button type="button" class="icon-btn" onclick={() => void copy(inst.public_ip!, 'public IP')} aria-label="Copy public IP" title="Copy public IP"><Icon name="copy" size={12} /></button>{/if}</dd>
          <dt>VPC / subnet</dt><dd class="mono">{inst.vpc_id ?? '—'} / {inst.subnet_id ?? '—'}</dd>
          <dt>Platform</dt><dd>{inst.platform ?? 'linux'}</dd>
          <dt>Launched</dt><dd>{fmtDate(inst.launch_time)} <span class="dim">({fmtAgo(inst.launch_time)})</span></dd>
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
      {#key `${account.id}/${rowRegion(inst)}/${inst.instance_id}`}
        <MetricsPanel accountId={account.id} namespace="AWS/EC2" dimValue={inst.instance_id} region={rowRegion(inst)} instanceType={inst.type} {onsignin} />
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
  .pad {
    padding: 12px;
  }
  .more-row {
    display: flex;
    justify-content: center;
    padding: 10px;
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
  .trow.sel {
    background: var(--accent-soft);
  }
  .tbl {
    width: 100%;
    /* With the drawer open the pane gets narrow; keep the columns readable
       and let .tbl-wrap scroll sideways instead of squeezing every cell. */
    min-width: 760px;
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
  .tbl .act {
    width: 32px;
    text-align: end;
  }
  .trow {
    cursor: pointer;
  }
  .trow:hover {
    background: var(--hover);
  }
  .trow:focus-visible {
    background: var(--surface-2);
    outline: none;
    box-shadow: inset 0 0 0 2px var(--accent-text);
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
  .dt {
    display: flex;
    flex-direction: column;
    gap: 10px;
    font-size: var(--fs-m);
    padding: 12px 14px;
  }
  .dt-top {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .spacer {
    flex: 1;
  }
  .cp-dd {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  dl.kv {
    display: grid;
    grid-template-columns: fit-content(42%) minmax(0, 1fr);
    gap: 4px 12px;
    margin: 0;
  }
  .kv dt {
    color: var(--text-dim);
  }
  .kv dd {
    margin: 0;
    overflow-wrap: anywhere;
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
  /* key=value metadata, not a status Badge: it must truncate a long value
     (ARNs, paths) inside the drawer, which a Badge chip never does. */
  .tags .kv {
    font-size: var(--fs-s);
    padding: 2px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--border);
    background: var(--surface-2);
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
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
