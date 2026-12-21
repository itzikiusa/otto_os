<script lang="ts">
  // Container Overview tab: summary metadata grid, clickable localhost port
  // links, environment variables with masked secrets + click-to-reveal,
  // mounts, networks, and collapsible labels.
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const ContainerChecks = lazyComponent(() => import('./ContainerChecks.svelte'));
  import { exposure, mountAdvice, restartExplanation } from './engine-review';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { openExternal } from '../../lib/external';
  import { rel } from '../../lib/stores/now.svelte';
  import { ListWindow } from '../../lib/listWindow.svelte';
  import type { ContainerDetail, ContainerSummary } from '../../lib/api/types/containers';
  import {
    containerStateInfo,
    displayEnvEntry,
    formatPortMapping,
    portUrl,
  } from './containers-util';

  interface Props {
    container: ContainerSummary;
    contextKey: string;
    members: ContainerSummary[];
    detail: ContainerDetail | null;
    loading: boolean;
    error: string | null;
    revealingSecret: boolean;
    revealedKeys: ReadonlySet<string>;
    revealedValues?: ReadonlyMap<string, string>;
    onretry: () => void;
    ontogglesecret: (key: string) => void;
    onhideallsecrets: () => void;
  }

  let {
    container,
    contextKey,
    members,
    detail,
    loading,
    error,
    revealingSecret,
    revealedKeys,
    revealedValues,
    onretry,
    ontogglesecret,
    onhideallsecrets,
  }: Props = $props();

  let showLabels = $state(false);
  let checksOpen = $state(false);
  let envQuery = $state('');
  const envLw = new ListWindow('tbody tr:not(.tw-spacer)', { min: 80, overscan: 15, rowH: 30 });
  const envKeyLowerCache = new WeakMap<object, string>();
  function envKeyLower(entry: { key: string }): string {
    let low = envKeyLowerCache.get(entry);
    if (low === undefined) { low = entry.key.toLowerCase(); envKeyLowerCache.set(entry, low); }
    return low;
  }

  $effect(() => {
    void container.id;
    showLabels = false;
    checksOpen = false;
    envQuery = '';
  });

  const stateBadge = $derived(containerStateInfo(detail?.state ?? container.state));
  const ports = $derived(detail?.ports ?? container.ports);
  const labelEntries = $derived(Object.entries(detail?.labels ?? container.labels ?? {}));
  const cmdLine = $derived(
    detail ? [...detail.entrypoint, ...detail.cmd].join(' ') : container.command,
  );
  const filteredEnv = $derived.by(() => {
    const entries = detail?.env ?? [];
    const q = envQuery.trim().toLowerCase();
    if (!q) return entries;
    return entries.filter((entry) => {
      if (envKeyLower(entry).includes(q)) return true;
      const view = displayEnvEntry(entry, revealedKeys, revealedValues);
      return !view.isMasked && view.text.toLowerCase().includes(q);
    });
  });
  const envWin = $derived(envLw.range(filteredEnv.length));
</script>

<div class="ct-overview-scroll">
  <LoadState
    what="container details"
    {loading}
    {error}
    empty={!detail}
    {onretry}
  >
    {#if detail}
      <div class="ct-section">
        <h3 class="section-title">Summary</h3>
        <dl class="ct-kv-grid">
          <div class="ct-kv">
            <dt>Status</dt>
            <dd>{detail.status || stateBadge.label}</dd>
          </div>
          <div class="ct-kv">
            <dt>Created</dt>
            <dd title={detail.created}>{rel(detail.created)}</dd>
          </div>
          {#if detail.started_at}
            <div class="ct-kv">
              <dt>Started</dt>
              <dd title={detail.started_at}>{rel(detail.started_at)}</dd>
            </div>
          {/if}
          <div class="ct-kv">
            <dt>Restart policy</dt>
            <dd>{detail.restart_policy || 'no'}</dd>
          </div>
          <div class="ct-kv">
            <dt>PID / Exit</dt>
            <dd class="ct-mono" dir="ltr">
              {detail.running ? `PID ${detail.pid}` : `Exit ${detail.exit_code}${detail.oom_killed ? ' (OOM)' : ''}`}
            </dd>
          </div>
          {#if detail.working_dir}
            <div class="ct-kv">
              <dt>Working dir</dt>
              <dd class="ct-kv-copy">
                <span class="ct-mono ct-ellipsis" dir="ltr" title={detail.working_dir}>{detail.working_dir}</span>
                <button
                  type="button"
                  class="icon-btn ct-copy-inline"
                  aria-label="Copy working directory"
                  title="Copy working directory"
                  onclick={() => void copyWithToast(detail.working_dir, 'working directory')}
                >
                  <Icon name="copy" size={12} />
                </button>
              </dd>
            </div>
          {/if}
          {#if cmdLine}
            <div class="ct-kv ct-kv-wide">
              <dt>Command</dt>
              <dd class="ct-kv-copy">
                <span class="ct-mono ct-ellipsis" dir="ltr" title={cmdLine}>{cmdLine}</span>
                <button
                  type="button"
                  class="icon-btn ct-copy-inline"
                  aria-label="Copy command"
                  title="Copy command"
                  onclick={() => void copyWithToast(cmdLine, 'command')}
                >
                  <Icon name="copy" size={12} />
                </button>
              </dd>
            </div>
          {/if}
        </dl>
      </div>

      {#if detail.restart_count || detail.health_checks?.length || detail.oom_killed || detail.exit_code}
        <details class="ct-section">
          <summary>Restarts · {detail.restart_count ?? '—'} · {restartExplanation(detail)}</summary>
          {#each detail.health_checks ?? [] as check}
            <div>{check.end} · Health probe exit {check.exit_code ?? '—'}</div>
          {/each}
        </details>
      {/if}
      <div class="ct-section">
        <details class="checks" bind:open={checksOpen}>
          <summary>Image, ports and configuration</summary>
          {#if checksOpen}
            {#key detail.id}
              <LazyMount lazy={ContainerChecks} what="container checks" variant="compact" props={{ detail, members, target: contextKey }} />
            {/key}
          {/if}
        </details>
      </div>

      {#if ports.length > 0}
        <div class="ct-section">
          <h3 class="section-title">Ports</h3>
          <div class="ct-ports-list">
            {#each ports as p (`${p.ip ?? ''}:${p.public_port ?? ''}:${p.private_port}/${p.protocol}`)}
              {@const href = portUrl(p)}
              {#if p.public_port}
                <span class:ct-exposed={exposure(p) !== 'Loopback'} dir="ltr">{p.ip || '?'} · {exposure(p)}</span>
              {/if}
              {#if href}
                <button
                  type="button"
                  class="btn small ct-port-link"
                  dir="ltr"
                  title={`Open ${href} in browser`}
                  onclick={() => void openExternal(href)}
                >
                  <Icon name="external" size={12} />
                  <span>{formatPortMapping(p)}</span>
                </button>
              {:else}
                <Badge tone="neutral" variant="outline" label={formatPortMapping(p)} />
              {/if}
            {/each}
          </div>
        </div>
      {/if}

      <div class="ct-section">
        <div class="ct-section-head">
          <h3 class="section-title">
            Environment ({envQuery.trim() ? `${filteredEnv.length} / ${detail.env.length}` : detail.env.length})
          </h3>
          <div class="ct-section-tools">
            {#if detail.env.length > 0}
              <div class="ct-env-search">
                <Icon name="search" size={12} />
                <input
                  class="ct-env-search-input"
                  type="search"
                  dir="auto"
                  aria-label="Filter environment variables"
                  placeholder="Filter env…"
                  bind:value={envQuery}
                />
                {#if envQuery}
                  <button
                    type="button"
                    class="icon-btn"
                    aria-label="Clear environment filter"
                    title="Clear environment filter"
                    onclick={() => (envQuery = '')}
                  >
                    <Icon name="x" size={12} />
                  </button>
                {/if}
              </div>
            {/if}
            {#if revealedKeys.size > 0}
              <button type="button" class="btn small ghost" onclick={onhideallsecrets}>
                <Icon name="eyeOff" size={12} /> Hide revealed
              </button>
            {/if}
          </div>
        </div>
        {#if detail.env.length === 0}
          <p class="ct-empty-note">No environment variables configured.</p>
        {:else if filteredEnv.length === 0}
          <p class="ct-empty-note">
            No environment variables match “{envQuery}”.
            <button type="button" class="btn small ghost" onclick={() => (envQuery = '')}>Clear filter</button>
          </p>
        {:else}
          <div class="ct-table-wrap" {@attach envLw.attach}>
            <table class="ct-table">
              <thead>
                <tr>
                  <th>Variable</th>
                  <th>Value</th>
                  <th class="ct-col-act"><span class="sr-only">Actions</span></th>
                </tr>
              </thead>
              <tbody>
                {#if envWin.top}<tr class="tw-spacer" aria-hidden="true"><td colspan="3" style:height="{envWin.top}px"></td></tr>{/if}
                {#each filteredEnv.slice(envWin.start, envWin.end) as entry (entry.key)}
                  {@const view = displayEnvEntry(entry, revealedKeys, revealedValues)}
                  <tr>
                    <td class="ct-mono ct-env-key" dir="ltr" title={entry.key}>
                      {entry.key}
                      {#if view.isSecret}
                        <span class="ct-secret-tag">secret</span>
                      {/if}
                    </td>
                    <td
                      class="ct-mono ct-env-val"
                      class:ct-masked={view.isMasked}
                      dir="ltr"
                      title={view.isMasked ? 'Masked secret — click eye to reveal' : view.text}
                    >
                      {view.text || '—'}
                    </td>
                    <td class="ct-col-act">
                      <div class="ct-row-acts">
                        {#if view.isSecret}
                          <button
                            type="button"
                            class="icon-btn"
                            disabled={revealingSecret}
                            aria-label={view.isMasked ? `Reveal ${entry.key}` : `Hide ${entry.key}`}
                            title={view.isMasked ? `Reveal ${entry.key}` : `Hide ${entry.key}`}
                            onclick={() => ontogglesecret(entry.key)}
                          >
                            <Icon name={view.isMasked ? 'eye' : 'eyeOff'} size={13} />
                          </button>
                        {/if}
                        <button
                          type="button"
                          class="icon-btn"
                          disabled={view.isMasked}
                          aria-label={`Copy ${entry.key}`}
                          title={view.isMasked ? 'Reveal value before copying' : `Copy ${entry.key}`}
                          onclick={() => void copyWithToast(view.text, entry.key)}
                        >
                          <Icon name="copy" size={12} />
                        </button>
                      </div>
                    </td>
                  </tr>
                {/each}
                {#if envWin.bottom}<tr class="tw-spacer" aria-hidden="true"><td colspan="3" style:height="{envWin.bottom}px"></td></tr>{/if}
              </tbody>
            </table>
          </div>
        {/if}
      </div>

      {#if detail.mounts.length > 0}
        <div class="ct-section">
          <h3 class="section-title">Mounts ({detail.mounts.length})</h3>
          <div class="ct-table-wrap">
            <table class="ct-table">
              <thead>
                <tr>
                  <th>Type</th>
                  <th>Source</th>
                  <th>Target</th>
                  <th>Access</th>
                </tr>
              </thead>
              <tbody>
                {#each detail.mounts as m (`${m.source}:${m.destination}`)}
                  <tr>
                    <td>{m.mount_type}</td>
                    <td class="ct-mono" dir="ltr" title={m.source}>
                      {#if m.source}
                        <span class="ct-cell-copy">
                          <span class="ct-ellipsis">{m.source}</span>
                          <button
                            type="button"
                            class="icon-btn ct-copy-inline"
                            aria-label={`Copy mount source ${m.source}`}
                            title="Copy mount source"
                            onclick={() => void copyWithToast(m.source, 'mount source')}
                          >
                            <Icon name="copy" size={12} />
                          </button>
                        </span>
                      {:else}
                        —
                      {/if}
                    </td>
                    <td class="ct-mono" dir="ltr" title={m.destination}>
                      <span class="ct-cell-copy">
                        <span class="ct-ellipsis">{m.destination}</span>
                        <button
                          type="button"
                          class="icon-btn ct-copy-inline"
                          aria-label={`Copy mount target ${m.destination}`}
                          title="Copy mount target"
                          onclick={() => void copyWithToast(m.destination, 'mount target')}
                        >
                          <Icon name="copy" size={12} />
                        </button>
                      </span>
                    </td>
                    <td>
                      <details>
                        <summary>{m.rw && !m.mode?.split(',').includes('ro') ? 'Read/Write' : 'Read-only'}{m.mode ? ` · ${m.mode}` : ''}</summary>
                        <p>{mountAdvice(m, detail.process_user)}</p>
                        <code dir="ltr">{m.source} → {m.destination}</code>
                      </details>
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        </div>
      {/if}

      {#if detail.networks.length > 0}
        <div class="ct-section">
          <h3 class="section-title">Networks ({detail.networks.length})</h3>
          <div class="ct-table-wrap">
            <table class="ct-table">
              <thead>
                <tr>
                  <th>Network</th>
                  <th>IP address</th>
                  <th>Gateway</th>
                </tr>
              </thead>
              <tbody>
                {#each detail.networks as n (n.network_id || n.name)}
                  <tr>
                    <td>{n.name}</td>
                    <td class="ct-mono" dir="ltr">
                      {#if n.ip_address}
                        <span class="ct-cell-copy">
                          <span>{n.ip_address}</span>
                          <button
                            type="button"
                            class="icon-btn ct-copy-inline"
                            aria-label={`Copy IP ${n.ip_address}`}
                            title="Copy IP address"
                            onclick={() => void copyWithToast(n.ip_address, 'IP address')}
                          >
                            <Icon name="copy" size={12} />
                          </button>
                        </span>
                      {:else}
                        —
                      {/if}
                    </td>
                    <td class="ct-mono" dir="ltr">
                      {#if n.gateway}
                        <span class="ct-cell-copy">
                          <span>{n.gateway}</span>
                          <button
                            type="button"
                            class="icon-btn ct-copy-inline"
                            aria-label={`Copy gateway ${n.gateway}`}
                            title="Copy gateway"
                            onclick={() => void copyWithToast(n.gateway, 'gateway')}
                          >
                            <Icon name="copy" size={12} />
                          </button>
                        </span>
                      {:else}
                        —
                      {/if}
                    </td>
                  </tr>
                {/each}
              </tbody>
            </table>
          </div>
        </div>
      {/if}

      {#if labelEntries.length > 0}
        <div class="ct-section">
          <button
            type="button"
            class="btn small ghost"
            aria-expanded={showLabels}
            onclick={() => (showLabels = !showLabels)}
          >
            <Icon name={showLabels ? 'chevronDown' : 'chevronRight'} size={12} />
            Labels ({labelEntries.length})
          </button>
          {#if showLabels}
            <div class="ct-table-wrap ct-labels-wrap">
              <table class="ct-table">
                <thead>
                  <tr>
                    <th>Key</th>
                    <th>Value</th>
                  </tr>
                </thead>
                <tbody>
                  {#each labelEntries as [k, v] (k)}
                    <tr>
                      <td class="ct-mono" dir="ltr">{k}</td>
                      <td class="ct-mono" dir="ltr">{v || '—'}</td>
                    </tr>
                  {/each}
                </tbody>
              </table>
            </div>
          {/if}
        </div>
      {/if}
    {/if}
  </LoadState>
</div>

<style>
  .ct-exposed { color: var(--warning); font-weight: 500; }
  summary { cursor: pointer; }
  .checks { overflow-wrap: anywhere; font-size: var(--fs-s); }
  .checks > summary { font-weight: 500; }
  td details[open] { white-space: normal; overflow-wrap: anywhere; min-inline-size: 180px; }
  .ct-overview-scroll {
    flex: 1;
    min-block-size: 0;
    overflow-y: auto;
    padding: 16px;
    display: flex;
    flex-direction: column;
    gap: 20px;
  }
  .ct-section {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .ct-section-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .ct-section-tools {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .ct-env-search {
    display: flex;
    align-items: center;
    gap: 6px;
    inline-size: 190px;
    block-size: 24px;
    padding-inline: 8px 2px;
    border: 1px solid var(--control-border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text-dim);
  }
  .ct-env-search:focus-within {
    border-color: var(--accent-text);
    box-shadow: 0 0 0 3px var(--accent-soft-strong);
  }
  .ct-env-search-input {
    flex: 1;
    min-inline-size: 0;
    border: 0;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-xs);
    outline: none;
  }
  .ct-env-search-input::placeholder {
    color: var(--text-dim);
  }
  .ct-kv-copy,
  .ct-cell-copy {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    max-inline-size: 100%;
    min-inline-size: 0;
  }
  .ct-ellipsis {
    min-inline-size: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ct-copy-inline {
    flex-shrink: 0;
    opacity: 0.65;
  }
  .ct-copy-inline:hover,
  .ct-copy-inline:focus-visible {
    opacity: 1;
  }
  .ct-kv-grid {
    margin: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(190px, 1fr));
    gap: 10px 16px;
    padding: 12px 14px;
    border-radius: var(--radius-m);
    border: 1px solid var(--border);
    background: var(--surface);
  }
  .ct-kv {
    min-inline-size: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .ct-kv-wide {
    grid-column: 1 / -1;
  }
  .ct-kv dt {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ct-kv dd {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ct-ports-list {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .ct-port-link {
    font-family: var(--font-mono);
    color: var(--accent-text);
  }
  .ct-table-wrap {
    overflow-x: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .ct-labels-wrap {
    margin-block-start: 6px;
  }
  .ct-table {
    inline-size: 100%;
    border-collapse: collapse;
    font-size: var(--fs-s);
  }
  .ct-table th {
    text-align: start;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    padding: 8px 10px;
    border-block-end: 1px solid var(--border);
    white-space: nowrap;
  }
  .ct-table td {
    padding: 6px 10px;
    border-block-end: 1px solid var(--border);
    vertical-align: middle;
    max-inline-size: 360px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ct-table tbody tr:last-child td {
    border-block-end: 0;
  }
  .ct-table tbody tr:hover {
    background: var(--hover);
  }
  .tw-spacer td { padding: 0; border: 0; }
  .ct-col-act {
    inline-size: 64px;
    text-align: end;
  }
  .ct-row-acts {
    display: inline-flex;
    align-items: center;
    gap: 2px;
  }
  .ct-env-key {
    font-weight: 500;
  }
  .ct-secret-tag {
    margin-inline-start: 6px;
    font-family: var(--font-ui);
    font-size: var(--fs-xs);
    color: var(--warning);
  }
  .ct-env-val.ct-masked {
    color: var(--text-dim);
  }
  .ct-mono {
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .ct-empty-note {
    margin: 0;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .sr-only {
    position: absolute;
    inline-size: 1px;
    block-size: 1px;
    overflow: hidden;
    clip: rect(0, 0, 0, 0);
    white-space: nowrap;
  }
</style>
