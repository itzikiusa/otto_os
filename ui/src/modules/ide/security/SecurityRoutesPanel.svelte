<script lang="ts">
  import { onMount } from 'svelte';
  import { getCollator } from '../../../lib/intlCache';
  const ROUTES_COLLATOR = getCollator();
  import { api } from '../../../lib/api/client';
  import { copyWithToast } from '../../../lib/clipboard';
  import { loadErrorText } from '../../../lib/loadError';
  import type { DiscoveredEndpoint, RouteDiscoveryReport } from '../../../lib/api/types';
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Notice from '../../../lib/components/Notice.svelte';
  import { TableWindow } from '../../../lib/tableWindow.svelte';
  import { getCachedSecurityRoutes, setCachedSecurityRoutes } from './projectSecurity.svelte';
  import { downloadDiscoveredOpenApi } from './securityReportExport';

  interface Props {
    base: string;
    projectName: string;
    onOpenEndpoint?: (endpoint: DiscoveredEndpoint) => void;
    onClose: () => void;
  }

  type AuthPostureFilter = 'all' | 'public' | 'unannotated' | 'auth';
  const METHOD_PILLS = ['ALL', 'GET', 'POST', 'PUT', 'PATCH', 'DELETE'] as const;
  const routesTw = new TableWindow(80, 15);

  let { base, projectName, onOpenEndpoint, onClose }: Props = $props();

  let report = $state.raw<RouteDiscoveryReport | null>(null);
  let loading = $state(true);
  let error = $state('');
  let search = $state('');
  let debouncedSearch = $state('');
  let repoFilter = $state('all');
  let methodFilter = $state<string>('ALL');
  let authFilter = $state<AuthPostureFilter>('all');
  let alive = true;

  $effect(() => {
    const q = search;
    if (!q.trim()) {
      debouncedSearch = '';
      return;
    }
    const timer = setTimeout(() => {
      debouncedSearch = q;
    }, 80);
    return () => clearTimeout(timer);
  });

  const indexedEndpoints = $derived.by(() =>
    (report?.endpoints ?? []).map((ep) => ({
      ep,
      methodUpper: ep.method.toUpperCase(),
      haystack: `${ep.method} ${ep.path} ${ep.repo} ${ep.file} ${ep.framework} ${ep.auth_hint ?? ''}`.toLowerCase(),
    })),
  );

  const uniqueRepos = $derived.by(() => {
    const names = new Set<string>();
    for (const ep of report?.endpoints ?? []) names.add(ep.repo);
    return [...names].sort((a, b) => ROUTES_COLLATOR.compare(a, b));
  });

  const hasActiveRouteFilters = $derived(
    Boolean(search.trim()) || repoFilter !== 'all' || methodFilter !== 'ALL' || authFilter !== 'all',
  );

  const filteredEndpoints = $derived.by(() => {
    const query = debouncedSearch.trim().toLowerCase();
    const out: DiscoveredEndpoint[] = [];
    for (let i = 0; i < indexedEndpoints.length; i += 1) {
      const row = indexedEndpoints[i];
      const ep = row.ep;
      if (repoFilter !== 'all' && ep.repo !== repoFilter) continue;
      if (methodFilter !== 'ALL' && row.methodUpper !== methodFilter) continue;
      if (authFilter === 'public' && ep.auth_hint !== 'explicitly_public') continue;
      if (authFilter === 'unannotated' && Boolean(ep.auth_hint)) continue;
      if (authFilter === 'auth' && (!ep.auth_hint || ep.auth_hint === 'explicitly_public')) continue;
      if (query && !row.haystack.includes(query)) continue;
      out.push(ep);
    }
    return out;
  });
  const routesWin = $derived(routesTw.range(filteredEndpoints.length));

  function clearRouteFilters(): void {
    search = '';
    debouncedSearch = '';
    repoFilter = 'all';
    methodFilter = 'ALL';
    authFilter = 'all';
  }

  async function discover(refresh = false) {
    loading = true;
    error = '';
    try {
      const url = refresh ? `${base}/routes?refresh=true` : `${base}/routes`;
      const next = await api.long.get<RouteDiscoveryReport>(url);
      if (alive) {
        report = next;
        setCachedSecurityRoutes(base, next);
      }
    } catch (e) {
      if (alive) error = loadErrorText(e);
    } finally {
      if (alive) loading = false;
    }
  }

  onMount(() => {
    const cached = getCachedSecurityRoutes(base);
    if (cached) {
      report = cached;
      loading = false;
    } else {
      void discover(false);
    }
    return () => { alive = false; };
  });

  function methodTone(method: string): 'info' | 'warn' | 'bad' | 'ok' | 'neutral' {
    switch (method.toUpperCase()) {
      case 'GET':
      case 'HEAD':
        return 'info';
      case 'POST':
        return 'ok';
      case 'PUT':
      case 'PATCH':
        return 'warn';
      case 'DELETE':
        return 'bad';
      default:
        return 'neutral';
    }
  }
</script>

<section class="sec-routes-card" data-testid="security-routes-panel" data-security-panel="routes" aria-label="Discovered API routes and OpenAPI">
  <header class="sec-routes-head">
    <div class="sec-routes-title">
      <h3>Discovered API routes</h3>
      {#if report}
        <span class="sec-muted">
          {report.endpoints.length} {report.endpoints.length === 1 ? 'route' : 'routes'} across {report.roots_scanned.length} {report.roots_scanned.length === 1 ? 'repo' : 'repos'}
          · {report.openapi_files.length} existing OpenAPI {report.openapi_files.length === 1 ? 'spec' : 'specs'}
        </span>
      {/if}
    </div>
    <div class="sec-routes-actions">
      {#if report && report.endpoints.length > 0}
        <button type="button" class="btn small" onclick={() => report && downloadDiscoveredOpenApi(report, projectName)}>
          Download OpenAPI JSON
        </button>
      {/if}
      <button type="button" class="btn small ghost" disabled={loading} onclick={() => void discover(true)}>
        Refresh
      </button>
      <button type="button" class="icon-btn" aria-label="Close API routes panel" title="Close" onclick={onClose}>
        <Icon name="x" size={14} />
      </button>
    </div>
  </header>

  {#if !loading && !error && report?.notes?.length}
    <Notice tone="warn" title="Some routes are missing" testid="security-routes-missing">{report.notes.join(' ')}</Notice>
  {/if}
  {#if loading}
    <LoadState what="API routes" loading empty />
  {:else if error}
    <LoadState what="API routes" {error} empty onretry={() => void discover()} />
  {:else if report && report.endpoints.length === 0}
    <EmptyState
      icon="globe"
      title="No HTTP routes discovered"
      body="Otto statically scans Go (Fiber/Gin/Chi/Echo/net/http), Express/Fastify, Rust (Axum/Actix), Java (Spring/JAX-RS), and OpenAPI specs across all project repositories."
    />
  {:else if report}
    <div class="sec-routes-filters">
      <input
        type="search"
        dir="auto"
        class="sec-routes-search"
        aria-label="Filter discovered routes"
        placeholder="Filter by path, method, repo, framework, or file…"
        bind:value={search}
      />
      {#if uniqueRepos.length > 1}
        <select aria-label="Filter routes by repository" bind:value={repoFilter}>
          <option value="all">All repos ({uniqueRepos.length})</option>
          {#each uniqueRepos as repo (repo)}
            <option value={repo}>{repo}</option>
          {/each}
        </select>
      {/if}
      <select aria-label="Filter routes by auth posture" bind:value={authFilter}>
        <option value="all">All auth</option>
        <option value="public">Public</option>
        <option value="unannotated">Unannotated</option>
        <option value="auth">Auth detected</option>
      </select>
      {#if hasActiveRouteFilters}
        <button type="button" class="btn small ghost" onclick={clearRouteFilters}>Clear filters</button>
      {/if}
    </div>

    <div class="sec-route-methods" role="group" aria-label="Filter routes by HTTP method">
      {#each METHOD_PILLS as method (method)}
        <button
          type="button"
          class="chip"
          aria-pressed={methodFilter === method}
          onclick={() => { methodFilter = methodFilter === method && method !== 'ALL' ? 'ALL' : method; }}
        >
          {method === 'ALL' ? 'All methods' : method}
        </button>
      {/each}
    </div>

    {#if filteredEndpoints.length === 0}
      <EmptyState
        icon="globe"
        title="No routes match the current filters"
        body="Try clearing the method, auth posture, repository, or search filter."
        actionLabel="Clear filters"
        onaction={clearRouteFilters}
      />
    {:else}
      <div class="sec-routes-list-wrap" bind:clientHeight={routesTw.viewH} onscroll={routesTw.onscroll} {@attach routesTw.attach}>
        <table class="sec-routes-table">
          <thead>
            <tr>
              <th>Method</th>
              <th>Path</th>
              <th>Framework</th>
              <th>Source</th>
              <th>Auth hint</th>
              <th aria-label="Copy route"></th>
            </tr>
          </thead>
          <tbody>
            {#if routesWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="6" style:height="{routesWin.top}px"></td></tr>{/if}
            {#each filteredEndpoints.slice(routesWin.start, routesWin.end) as ep (`${ep.root}:${ep.method}:${ep.path}`)}
              <tr>
                <td><Badge tone={methodTone(ep.method)} label={ep.method} /></td>
                <td class="sec-route-path"><code>{ep.path}</code></td>
                <td><span class="sec-muted">{ep.framework}</span></td>
                <td>
                  {#if onOpenEndpoint}
                    <button
                      type="button"
                      class="sec-route-link"
                      onclick={() => onOpenEndpoint?.(ep)}
                      title={`${ep.repo}/${ep.file}${ep.line ? `:${ep.line}` : ''}`}
                    >
                      {ep.repo}/{ep.file}{ep.line ? `:${ep.line}` : ''}
                    </button>
                  {:else}
                    <span class="sec-muted">{ep.repo}/{ep.file}{ep.line ? `:${ep.line}` : ''}</span>
                  {/if}
                </td>
                <td>
                  {#if ep.auth_hint === 'explicitly_public'}
                    <Badge tone="warn" label="Public" />
                  {:else if ep.auth_hint === 'optional_auth'}
                    <Badge tone="info" label="Optional auth" />
                  {:else if ep.auth_hint}
                    <Badge tone="ok" label="Auth detected" />
                  {:else}
                    <span class="sec-muted">Unannotated</span>
                  {/if}
                </td>
                <td>
                  <button
                    type="button"
                    class="icon-btn"
                    aria-label={`Copy ${ep.method} ${ep.path}`}
                    title={`Copy ${ep.method} ${ep.path}`}
                    onclick={() => void copyWithToast(`${ep.method} ${ep.path}`, 'Route')}
                  >
                    <Icon name="copy" size={12} />
                  </button>
                </td>
              </tr>
            {/each}
            {#if routesWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="6" style:height="{routesWin.bottom}px"></td></tr>{/if}
          </tbody>
        </table>
      </div>
    {/if}
  {/if}
</section>

<style>
  .sec-routes-card {
    /* Opened from the fixed header: land clear of the scroll edge. */
    scroll-margin-block-start: var(--sp-6);
    display: grid;
    gap: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: var(--sp-5);
  }
  .sec-routes-head,
  .sec-routes-actions,
  .sec-routes-filters,
  .sec-route-methods {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-3);
  }
  .sec-routes-head {
    justify-content: space-between;
  }
  .sec-routes-title {
    display: grid;
    gap: var(--sp-1);
  }
  .sec-routes-title h3 {
    margin: 0;
    font-size: var(--fs-m);
  }
  .sec-muted {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .sec-routes-search {
    flex: 1 1 220px;
    min-inline-size: 0;
    color: var(--text);
    background: var(--surface-2);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    padding: var(--sp-2) var(--sp-4);
    font-size: var(--fs-s);
  }
  .sec-routes-filters select {
    color: var(--text);
    background: var(--surface-2);
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    padding: var(--sp-2) var(--sp-3);
    font-size: var(--fs-s);
  }
  .sec-routes-list-wrap {
    overflow-x: auto;
    max-block-size: 360px;
    overflow-y: auto;
  }
  .sec-routes-table {
    inline-size: 100%;
    border-collapse: collapse;
    font-size: var(--fs-xs);
  }
  .sec-routes-table th,
  .sec-routes-table td {
    text-align: start;
    padding: var(--sp-2) var(--sp-3);
    border-block-end: 1px solid var(--border);
    vertical-align: middle;
  }
  .sec-routes-table th {
    color: var(--text-dim);
    font-weight: 600;
    position: sticky;
    inset-block-start: 0;
    background: var(--surface);
  }
  .sec-route-path code {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
  }
  .sec-route-link {
    background: none;
    border: none;
    padding: 0;
    color: var(--accent-text);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    cursor: pointer;
    text-align: start;
  }
  .sec-route-link:hover {
    text-decoration: underline;
  }
</style>
