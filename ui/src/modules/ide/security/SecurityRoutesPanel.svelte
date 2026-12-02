<script lang="ts">
  import { onMount } from 'svelte';
  import { api } from '../../../lib/api/client';
  import { loadErrorText } from '../../../lib/loadError';
  import type { DiscoveredEndpoint, RouteDiscoveryReport } from '../../../lib/api/types';
  import Badge from '../../../lib/components/Badge.svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { getCachedSecurityRoutes, setCachedSecurityRoutes } from './projectSecurity.svelte';
  import { downloadDiscoveredOpenApi } from './securityReportExport';

  interface Props {
    base: string;
    projectName: string;
    onOpenEndpoint?: (endpoint: DiscoveredEndpoint) => void;
    onClose: () => void;
  }

  let { base, projectName, onOpenEndpoint, onClose }: Props = $props();

  let report = $state<RouteDiscoveryReport | null>(null);
  let loading = $state(true);
  let error = $state('');
  let search = $state('');
  let repoFilter = $state('all');
  let alive = true;

  const uniqueRepos = $derived.by(() => {
    const names = new Set<string>();
    for (const ep of report?.endpoints ?? []) names.add(ep.repo);
    return [...names].sort((a, b) => a.localeCompare(b));
  });

  const filteredEndpoints = $derived.by(() => {
    const query = search.trim().toLowerCase();
    return (report?.endpoints ?? []).filter((ep) => {
      if (repoFilter !== 'all' && ep.repo !== repoFilter) return false;
      if (!query) return true;
      return `${ep.method} ${ep.path} ${ep.repo} ${ep.file} ${ep.framework} ${ep.auth_hint ?? ''}`
        .toLowerCase()
        .includes(query);
    });
  });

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

<section class="sec-routes-card" data-testid="security-routes-panel" aria-label="Discovered API routes and OpenAPI">
  <header class="sec-routes-head">
    <div class="sec-routes-title">
      <h3>Discovered API Surface &amp; OpenAPI</h3>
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
    </div>

    <div class="sec-routes-list-wrap">
      <table class="sec-routes-table">
        <thead>
          <tr>
            <th>Method</th>
            <th>Path</th>
            <th>Framework</th>
            <th>Source</th>
            <th>Auth hint</th>
          </tr>
        </thead>
        <tbody>
          {#each filteredEndpoints.slice(0, 200) as ep (`${ep.root}:${ep.method}:${ep.path}`)}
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
            </tr>
          {/each}
        </tbody>
      </table>
      {#if filteredEndpoints.length > 200}
        <p class="sec-muted">Showing first 200 of {filteredEndpoints.length} routes. Download OpenAPI JSON for the complete list.</p>
      {/if}
    </div>
  {/if}
</section>

<style>
  .sec-routes-card {
    display: grid;
    gap: var(--sp-4);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    padding: var(--sp-5);
  }
  .sec-routes-head,
  .sec-routes-actions,
  .sec-routes-filters {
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
