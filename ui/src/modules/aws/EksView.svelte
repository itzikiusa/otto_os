<script lang="ts">
  import { announce } from '../../lib/announce.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import { sentenceCase } from '../../lib/labels';
  import Badge from '../../lib/components/Badge.svelte';
  import { toastError } from '../../lib/toastError';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  // EKS: clusters table (region switcher) + detail sheet with nodegroups and the
  // raw describe-cluster JSON. "Open in Kubernetes" [aws_eks Edit + kubernetes
  // Admin] imports a kubeconfig into an Otto-owned file (creates a k8s cluster
  // row) and navigates to `#/kubernetes/<clusterId>`.
  import { onDestroy, untrack } from 'svelte';
  import { aws } from '../../lib/stores/aws.svelte';
  import { k8s } from '../../lib/stores/k8s.svelte';
  import { api } from '../../lib/api/client';
  import { awsApi, isLoginRequired } from '../../lib/api/aws';
  import { auth } from '../../lib/stores/auth.svelte';
  import { router } from '../../lib/router.svelte';
  import { ctxMenu } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { copyTextOrThrow } from '../../lib/clipboard';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import JsonTree from '../../lib/components/JsonTree.svelte';
  import ViewToolbar from './ViewToolbar.svelte';
  import RegionPicker from './RegionPicker.svelte';
  import RegionErrors from './RegionErrors.svelte';
  import { ALL_REGIONS } from '../../lib/api/aws';
  import { fmtAgo, fmtDate, awsErrorText } from './util';
  import { awsLoadText } from './loadText';
  import { awsRegional, regionalEmptyPage } from './regionalState.svelte';
  import { findMatchingK8sCluster } from './crossLinks';
  import type { AwsAccount, AwsRegionError, EksClusterDetail, EksClusterSummary, K8sCluster } from '../../lib/api/types';


  interface Props {
    account: AwsAccount;
    onsignin: () => void;
  }
  let { account, onsignin }: Props = $props();

  $effect(() => { void resourceAccess.load('aws_account', account.id); });
  $effect(() => { if (!k8s.clustersLoaded) void k8s.loadClusters(); });
  const canImport = $derived(resourceAccess.can('aws_account', account.id, 'eks_import', 'aws_eks', 'edit') && auth.isRoot);
  function matchedK8s(c: EksClusterSummary): K8sCluster | null {
    return findMatchingK8sCluster(c, account.id, rowRegion(c), k8s.clusters);
  }
  function changedPrincipal(k: K8sCluster): boolean {
    return !!k.params?.eks_principal && !!account.principal_revision && k.params.eks_principal !== account.principal_revision;
  }
  function jumpToK8s(clusterId: string): void {
    router.go(`kubernetes/${encodeURIComponent(clusterId)}`);
  }
  // The view is remounted per account (AwsPage {#key}s on account+service), so
  // seeding the region from the initial account is intentional.
  // svelte-ignore state_referenced_locally
  let region = $state(account.region);
  let filter = $state('');
  let auto = $state(false);
  let loading = $state(false);
  let error = $state('');
  let moreError = $state('');
  $effect(() => { awsRegional.syncRevision(aws.accessRevision); });
  const clusters = $derived(aws.eks[`${account.id}:${region}`] ?? null);
  const allRegions = $derived(region === ALL_REGIONS);
  const regionErrors = $derived(awsRegional.getErrors('eks', account.id, region));
  const nextToken = $derived(awsRegional.getNextToken('eks', account.id, region));
  /** The region a cluster lives in (rows of an "All regions" list carry it). */
  const rowRegion = (c: EksClusterSummary): string => c.region ?? region;
  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    const list = clusters ?? [];
    return q ? list.filter((c) => c.name.toLowerCase().includes(q) || (c.version ?? '').includes(q)) : list;
  });

  // Region-scoped, latest-wins: a slow region-A reply (or error) that lands
  // after a switch to B must not overwrite B's error or end B's spinner.
  let loadSeq = 0;
  let disposed = false;
  async function load(more = false): Promise<void> {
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
        qs.set('max', '100');
        const tok = more ? awsRegional.getNextToken('eks', account.id, rg) : null;
        if (tok) qs.set('token', tok);
      }
      const r = await api.get<{
        clusters: EksClusterSummary[];
        region_errors?: AwsRegionError[];
        next_token?: string | null;
      }>(`/aws/accounts/${encodeURIComponent(account.id)}/eks/clusters?${qs}`, aws.inventorySignal(account.id));
      if (seq !== loadSeq || rev !== aws.accessRevision) return;
      const key = `${account.id}:${rg}`;
      const prev = more ? (aws.eks[key] ?? []) : [];
      aws.eks = { ...aws.eks, [key]: more ? prev.concat(r.clusters) : r.clusters };
      awsRegional.setErrors('eks', account.id, rg, r.region_errors);
      awsRegional.setNextToken('eks', account.id, rg, r.next_token ?? null);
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

  /** Backfill a cluster row in the table when on-demand detail loads it. */
  function hydrateRow(name: string, targetRegion: string, raw: unknown): void {
    if (disposed) return;
    const rec = raw && typeof raw === 'object' ? (raw as Record<string, unknown>) : null;
    if (!rec) return;
    const key = `${account.id}:${region}`;
    const list = aws.eks[key];
    if (!list) return;
    let changed = false;
    const next = list.map((item) => {
      if (item.name !== name || rowRegion(item) !== targetRegion) return item;
      changed = true;
      return {
        ...item,
        status: typeof rec.status === 'string' ? rec.status : item.status,
        version: typeof rec.version === 'string' ? rec.version : item.version,
        endpoint: typeof rec.endpoint === 'string' ? rec.endpoint : item.endpoint,
        arn: typeof rec.arn === 'string' ? rec.arn : item.arn,
        created_at: typeof rec.createdAt === 'string' ? rec.createdAt : item.created_at,
        details_pending: false,
      };
    });
    if (changed) aws.eks = { ...aws.eks, [key]: next };
  }

  let enriching = $state.raw<Record<string, boolean>>({});
  async function enrichCluster(c: EksClusterSummary): Promise<void> {
    const targetRegion = rowRegion(c);
    const k = `${targetRegion}/${c.name}`;
    if (enriching[k]) return;
    enriching = { ...enriching, [k]: true };
    try {
      const d = (await awsApi.eksCluster(account.id, c.name, targetRegion));
      hydrateRow(c.name, targetRegion, d.cluster);
    } catch (e) {
      toastError(`Couldn’t load details for ${c.name}`, e);
    } finally {
      enriching = { ...enriching, [k]: false };
    }
  }

  $effect(() => {
    void region;
    untrack(() => {
      void aws.loadRegions();
      void load();
    });
  });

  let detail = $state.raw<{ c: EksClusterSummary; d: EksClusterDetail | null; error: string } | null>(null);
  let detailRequest = 0;
  function dispose(): void {
    disposed = true;
    loadSeq++;
    detailRequest++;
  }
  onDestroy(dispose);
  async function openDetail(c: EksClusterSummary): Promise<void> {
    const request = ++detailRequest;
    const target = { ...c, region: rowRegion(c) };
    detail = { c: target, d: null, error: '' };
    try {
      const d = (await awsApi.eksCluster(account.id, target.name, target.region));
      if (request === detailRequest && detail) {
        hydrateRow(target.name, target.region, d.cluster);
        const rec = d.cluster && typeof d.cluster === 'object' ? (d.cluster as Record<string, unknown>) : null;
        const enrichedTarget: EksClusterSummary = rec
          ? {
              ...target,
              status: typeof rec.status === 'string' ? rec.status : target.status,
              version: typeof rec.version === 'string' ? rec.version : target.version,
              endpoint: typeof rec.endpoint === 'string' ? rec.endpoint : target.endpoint,
              arn: typeof rec.arn === 'string' ? rec.arn : target.arn,
              created_at: typeof rec.createdAt === 'string' ? rec.createdAt : target.created_at,
              details_pending: false,
            }
          : target;
        detail = { c: enrichedTarget, d, error: '' };
      }
    } catch (e) {
      if (request === detailRequest && detail) detail = { c: target, d: null, error: awsLoadText(e) };
    }
  }

  let importing = $state<string | null>(null);
  async function openInK8s(c: EksClusterSummary): Promise<void> {
    const isGone = () => typeof disposed === 'boolean' && disposed;
    if (!canImport || importing || isGone()) return;
    const acctId = account.id, reg = rowRegion(c), revision = account.target_revision;
    importing = c.name;
    try {
      if (!k8s.clustersLoaded) await k8s.loadClusters();
      if (isGone()) return;
      if (k8s.clustersError) {
        toasts.warn('Couldn’t check existing contexts', k8s.clustersError);
        return;
      }
      const taken = (alias: string) => k8s.clusters?.some(k => k.name === alias || k.context_name === alias);
      let alias = c.name;
      if (taken(alias)) {
        const response = await confirmer.promptText(
          `The context “${alias}” already exists. Choose a unique context name for ${account.name} · ${reg}.`,
          { title: 'Context name in use', placeholder: `${alias}-${reg}`, confirmLabel: 'Review' },
        );
        if (response == null || isGone() || account.id !== acctId) return;
        alias = response.trim();
        if (!alias || /\s/.test(alias) || alias.length > 200 || taken(alias)) {
          toasts.warn('Choose an unused name without spaces');
          return;
        }
      }
      const ok = await confirmer.ask(
        `Import “${c.name}” from ${account.name}${account.identity ? ` · ${account.identity.account} · ${account.identity.arn}` : ''} · ${reg} as “${alias}” in Kubernetes? Otto writes an Otto-owned kubeconfig (your ~/.kube/config is untouched) and links it to this AWS account for credentials.`,
        { title: 'Open in Kubernetes', confirmLabel: 'Import', danger: false },
      );
      if (!ok || isGone() || account.id !== acctId) return;
      const k = await awsApi.eksImport(acctId, c.name, { cluster_name_override: alias }, reg, revision);
      void k8s.loadClusters(true);
      if (!isGone()) toasts.success('Cluster imported', k.name);
      if (!isGone() && account.id === acctId) jumpToK8s(k.id);
    } catch (e) {
      if (!isGone()) toastError('Couldn’t import', e);
    } finally {
      importing = null;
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

  function menu(e: MouseEvent | KeyboardEvent, c: EksClusterSummary): void {
    const match = matchedK8s(c);
    ctxMenu.show(e, [
      { label: 'Details', icon: 'info', action: () => void openDetail(c) },
      ...(c.arn ? [{ label: 'Copy ARN', icon: 'copy', action: () => void copy(c.arn!, 'ARN') }] : []),
      ...(c.endpoint ? [{ label: 'Copy endpoint', icon: 'copy', action: () => void copy(c.endpoint!, 'endpoint') }] : []),
      ...(match && !changedPrincipal(match)
        ? [{ separator: true }, { label: 'Open in Kubernetes', icon: 'helm', action: () => jumpToK8s(match.id) }]
        : canImport
          ? [{ separator: true }, { label: 'Import into Kubernetes…', icon: 'helm', action: () => void openInK8s(c) }]
          : []),
    ]);
  }

  const loginNeeded = $derived(isLoginRequired(new Error(error)));
  // Spoken at the state edge through the shell's always-mounted announcer: a
  // live region inserted together with its text is not read (WebKit/VoiceOver).
  const detailError = $derived(detail?.error ?? '');
  $effect(() => { if (detailError) announce(`Couldn’t load the node groups. ${awsErrorText(detailError)}`, { assertive: true }); });
</script>

<ViewToolbar
  title="EKS"
  subtitle={clusters ? `${clusters.length}${nextToken ? '+' : ''} clusters` : ''}
  bind:filter
  filterPlaceholder="Filter clusters…"
  {loading}
  bind:auto
  {region}
  onrefresh={() => load(false)}
>
  <RegionPicker {account} service="eks" bind:region allowAll />
</ViewToolbar>

<div class="tbl-wrap">
  <RegionErrors errors={regionErrors} />
  {#if loading && !clusters}
    <div class="pad"><Skeleton rows={5} label="EKS clusters" /></div>
  {:else if error}
    <LoadState what="EKS clusters" error={awsErrorText(error)} empty onretry={() => void load()}>{#snippet errorActions()}{#if loginNeeded}<button class="btn primary" onclick={onsignin}><Icon name="key" size={12} /> Sign in</button>{/if}{/snippet}</LoadState>
  {:else if shown.length === 0}
    {@const page = regionalEmptyPage(nextToken, allRegions, moreError)}
    {#if page === 'retry'}
      <LoadState what="more clusters" error={awsErrorText(moreError)} empty onretry={() => void load(true)} />
    {:else}
      {@const more = page === 'more'}
      <EmptyState
        icon="helm"
        title={filter ? 'No matching clusters' : more ? 'No clusters on this page' : allRegions ? 'No EKS clusters in any enabled region' : `No EKS clusters in ${region}`}
        body={more ? 'More pages are available in this region.' : undefined}
        actionLabel={more ? (loading ? 'Loading more clusters…' : 'Load more clusters') : undefined}
        onaction={more ? () => void load(true) : undefined}
        actionKind="secondary"
      />
    {/if}
  {:else}
    <table class="tbl">
      <thead><tr><th>Cluster</th>{#if allRegions}<th>Region</th>{/if}<th>Status</th><th>Version</th><th class="hide-sm">Endpoint</th><th class="hide-sm">Created</th><th class="act"></th></tr></thead>
      <tbody>
        {#each shown as c (`${c.region ?? ''}/${c.name}`)}
          {@const match = matchedK8s(c)}
          <tr use:rowMenu class="trow" tabindex="0" onclick={() => void openDetail(c)} onkeydown={(e) => { if (e.target === e.currentTarget && (e.key === 'Enter' || e.key === ' ')) { e.preventDefault(); void openDetail(c); } }} oncontextmenu={(e) => menu(e, c)}>
            <td class="strong"><Icon name="helm" size={13} /> {c.name}</td>
            {#if allRegions}<td class="mono">{c.region ?? '—'}</td>{/if}
            <td>
              {#if c.details_pending}
                <button
                  type="button"
                  class="btn small"
                  disabled={enriching[`${rowRegion(c)}/${c.name}`]}
                  onclick={(e) => { e.stopPropagation(); void enrichCluster(c); }}
                >{enriching[`${rowRegion(c)}/${c.name}`] ? 'Loading details…' : 'Load details'}</button>
              {:else}
                <Badge tone={c.status === 'ACTIVE' ? 'ok' : 'warn'} label={sentenceCase(c.status)} />
              {/if}
            </td>
            <td class="mono">{c.version ?? '—'}</td>
            <td class="mono dim hide-sm" title={c.endpoint ?? ''}>{c.endpoint ?? '—'}</td>
            <td class="dim hide-sm" title={fmtDate(c.created_at)}>{fmtAgo(c.created_at)}</td>
            <td class="act">
              {#if match && changedPrincipal(match)}
                <Badge tone="warn" label="AWS identity changed" title="The imported context was created for another role or account. Review its credentials in Kubernetes." />
              {:else if match}
                <button class="btn small primary" onclick={(e) => { e.stopPropagation(); jumpToK8s(match.id); }} title="Jump directly to this cluster in the Kubernetes console">
                  <Icon name="helm" size={12} /> Open in Kubernetes
                </button>
              {:else if canImport}
                <button class="btn small" onclick={(e) => { e.stopPropagation(); void openInK8s(c); }} disabled={importing === c.name} title="Import this EKS cluster’s kubeconfig into the Kubernetes console">
                  <Icon name="helm" size={12} /> {importing === c.name ? 'Importing…' : 'Import into Kubernetes'}
                </button>
              {/if}
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
    {#if moreError}
      <div class="more-row">
        <LoadState variant="compact" what="more clusters" error={awsErrorText(moreError)} empty={false} onretry={() => void load(true)} />
      </div>
    {:else if nextToken && !allRegions}
      <div class="more-row">
        <button class="btn" onclick={() => void load(true)} disabled={loading}>{loading ? 'Loading more clusters…' : 'Load more clusters'}</button>
      </div>
    {/if}
  {/if}
</div>

{#if detail}
  {@const d = detail}
  {@const detailMatch = matchedK8s(d.c)}
  <Modal title={d.c.name} width={820} onclose={() => (detail = null)}>
    <div class="dt">
      <div class="dt-top">
        <Badge tone={d.c.status === 'ACTIVE' ? 'ok' : 'warn'} label={sentenceCase(d.c.status)} />
        <span class="mono">v{d.c.version ?? '?'}</span>
        <span class="mono dim ell" title={d.c.arn ?? ''}>{d.c.arn ?? ''}</span>
        <button class="btn small" onclick={() => router.go(`aws/${account.id}/logs/${encodeURIComponent(`/aws/eks/${d.c.name}/cluster`)}/${encodeURIComponent(rowRegion(d.c))}`)} title="Open the control-plane log group in CloudWatch Logs (needs control-plane logging enabled on the cluster)"><Icon name="text" size={12} /> Control-plane logs</button>
        {#if detailMatch && changedPrincipal(detailMatch)}
          <p>AWS identity changed since this import. Review the linked context “{detailMatch.context_name}” before using it.</p>
        {:else if detailMatch}
          <span class="spacer"></span>
          <button class="btn primary small" onclick={() => { detail = null; jumpToK8s(detailMatch.id); }}><Icon name="helm" size={12} /> Open in Kubernetes</button>
        {:else if canImport}
          <span class="spacer"></span>
          <button class="btn primary small" onclick={() => void openInK8s(d.c)} disabled={importing === d.c.name}><Icon name="helm" size={12} /> {importing === d.c.name ? 'Importing…' : 'Import into Kubernetes'}</button>
        {/if}
      </div>
      <h3>Node groups</h3>
      {#if d.error}
        <LoadState variant="compact" what="cluster details" error={awsErrorText(d.error)} empty onretry={() => void openDetail(d.c)} />
      {:else if !d.d}
        <Skeleton rows={3} />
      {:else}
        {@const ngErrors = d.d.nodegroup_errors ?? []}
        {#if ngErrors.length > 0}
          <div class="ng-err">
            <LoadState
              variant="compact"
              what="node groups"
              error={ngErrors.map((ne) => `${ne.name}: ${awsErrorText(ne.message)}`).join(' · ')}
              empty={false}
              onretry={() => void openDetail(d.c)}
            />
          </div>
        {/if}
        {#if d.d.nodegroups.length === 0 && ngErrors.length === 0}
          <p class="dim">No managed node groups (Fargate-only or self-managed nodes).</p>
        {:else if d.d.nodegroups.length > 0}
          <table class="tbl inner">
            <thead><tr><th>Name</th><th>Status</th><th class="num">Desired</th><th class="num">Min</th><th class="num">Max</th><th>Instance types</th><th>AMI</th></tr></thead>
            <tbody>
              {#each d.d.nodegroups as ng (ng.name)}
                <tr>
                  <td class="strong">{ng.name}</td>
                  <td><Badge tone={ng.status === 'ACTIVE' ? 'ok' : 'warn'} label={sentenceCase(ng.status)} /></td>
                  <td class="num mono">{ng.desired ?? '—'}</td>
                  <td class="num mono">{ng.min ?? '—'}</td>
                  <td class="num mono">{ng.max ?? '—'}</td>
                  <td class="mono">{ng.instance_types.join(', ')}</td>
                  <td class="mono dim">{ng.ami_type ?? '—'}</td>
                </tr>
              {/each}
            </tbody>
          </table>
        {/if}
        {#if d.d.nodegroups_truncated}
          <p class="dim">Showing the first 20 node groups for this cluster.</p>
        {/if}
      {/if}
      {#if d.d}
        <h3>Raw</h3>
        <div class="raw mono"><JsonTree value={d.d.cluster} /></div>
      {/if}
    </div>
  </Modal>
{/if}

<style>
  .pad {
    padding: 12px;
  }
  .more-row {
    display: flex;
    justify-content: center;
    padding: 10px;
  }
  .ng-err {
    margin-block: 4px;
  }
  .tbl-wrap {
    flex: 1;
    min-height: 0;
    overflow: auto;
  }
  .tbl {
    width: 100%;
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
    max-width: 320px;
  }
  .tbl .num {
    text-align: end;
  }
  .tbl .act {
    text-align: end;
    width: 1%;
  }
  .tbl.inner th {
    position: static;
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
  .dt {
    display: flex;
    flex-direction: column;
    gap: 10px;
    font-size: var(--fs-m);
  }
  .dt-top {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
  }
  .ell {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 100%;
  }
  .spacer {
    flex: 1;
  }
  h3 {
    margin: 6px 0 0;
    font-size: var(--fs-s);
    text-transform: uppercase;
    letter-spacing: .06em;
    color: var(--text-dim);
  }
  .raw {
    font-size: var(--fs-s);
    max-height: 45vh;
    overflow: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    padding: 8px;
    background: var(--bg);
  }
  @media (max-width: 640px) {
    .hide-sm {
      display: none;
    }
  }
</style>
