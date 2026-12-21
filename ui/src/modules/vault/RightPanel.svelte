<script lang="ts">
  import { safeJsonParse } from '../../lib/safeJson';
  import { VAULT_INT_FMT } from './graphTruncation';
  // Right panel: Backlinks (linked mentions) · Outgoing links · Outline ·
  // Properties (frontmatter) · OKF validation card (OKF vaults only).
  import { untrack } from 'svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { lsGet, lsSet } from '../../lib/storage';
  import { vault } from './vault.svelte';
  import { linkPreview } from './previewStore.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  const PropertiesLazy = lazyComponent(() => import('./PropertiesEditor.svelte'));
  const KnowledgeOpsLazy = lazyComponent(() => import('./KnowledgeOpsPanel.svelte'));
  import KnowledgeMetadata from './KnowledgeMetadata.svelte';
  import { resolverFrom, slugifyHeading } from '../../lib/render/markdown';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { plural } from '../../lib/plural';
  import Badge from '../../lib/components/Badge.svelte';
  import { backlinksRemaining } from './backlinkPaging';

  const SECTIONS_KEY = 'otto_vault_right_sections';
  type SectionMap = { backlinks: boolean; outgoing: boolean; outline: boolean; props: boolean; okf: boolean; knowledge: boolean };
  const DEFAULT_OPEN: SectionMap = { backlinks: true, outgoing: true, outline: true, props: false, okf: false, knowledge: false };
  function loadSections(): SectionMap {
    try {
      const raw = safeJsonParse<unknown>(lsGet(SECTIONS_KEY), null);
      if (raw && typeof raw === 'object') return { ...DEFAULT_OPEN, ...raw };
    } catch { /* ignore */ }
    return { ...DEFAULT_OPEN };
  }
  let open = $state<SectionMap>(loadSections());
  function toggleSection(k: keyof SectionMap): void {
    open[k] = !open[k];
    lsSet(SECTIONS_KEY, JSON.stringify(open));
  }

  $effect(() => {
    const req = vault.detailSectionRequest;
    if (!req) return;
    untrack(() => {
      if (req.section in open) {
        open[req.section as keyof SectionMap] = true;
        lsSet(SECTIONS_KEY, JSON.stringify(open));
      }
    });
  });

  async function openOrCreateOutgoing(dstPath: string | null, rawTarget: string, newTab = false): Promise<void> {
    linkPreview.hide();
    const targetVault = vault.current?.id, targetWs = vault.wsId;
    let resolved = dstPath;
    const raw = rawTarget.split('#')[0]?.trim() ?? '';
    if (!resolved && raw) {
      resolved = resolverFrom(vault.note?.outgoing ?? [])(raw);
      if (!resolved && vault.current) {
        const hits = await vault.switcherQuery(raw).catch(() => []);
        if (vault.current?.id !== targetVault || vault.wsId !== targetWs) return;
        const want = raw.replace(/\.md$/i, '').toLowerCase();
        const exact = hits.find((h) => {
          const p = h.path.replace(/\.md$/i, '').toLowerCase();
          const base = p.split('/').pop() ?? p;
          return p === want || base === want || h.title.toLowerCase() === want || h.alias?.toLowerCase() === want;
        });
        if (exact) resolved = exact.path;
      }
    }
    if (resolved) {
      if (/\.md$/i.test(resolved)) void vault.open(resolved, { newTab });
      else void vault.openFile(resolved, { newTab });
      return;
    }
    if (!raw) return;
    const p = raw.endsWith('.md') ? raw : `${raw}.md`;
    const ok = await confirmer.ask(`Create “${p}”?`, { title: 'Create note', confirmLabel: 'Create', danger: false });
    if (ok && vault.current?.id === targetVault && vault.wsId === targetWs) void vault.createNote(p, `# ${raw}\n\n`);
  }

  const LIST_PAGE = 100;
  const OKF_PAGE = 50;
  let shownOutgoing = $state(LIST_PAGE);
  let shownOkfErrors = $state(OKF_PAGE);
  let shownOkfWarnings = $state(OKF_PAGE);
  let backlinkFilter = $state('');
  let outgoingFilter = $state('');
  $effect(() => {
    void vault.notePath;
    shownOutgoing = LIST_PAGE;
    backlinkFilter = '';
    outgoingFilter = '';
  });
  $effect(() => {
    void vault.okfReport;
    shownOkfErrors = OKF_PAGE;
    shownOkfWarnings = OKF_PAGE;
  });

  const filteredBacklinks = $derived.by(() => {
    const q = backlinkFilter.trim().toLowerCase();
    if (!q) return vault.backlinks;
    return vault.backlinks.filter((b) => b.title.toLowerCase().includes(q) || b.path.toLowerCase().includes(q) || (b.context ?? '').toLowerCase().includes(q));
  });
  const allOutgoing = $derived(vault.note?.outgoing ?? []);
  const filteredOutgoing = $derived.by(() => {
    const q = outgoingFilter.trim().toLowerCase();
    if (!q) return allOutgoing;
    return allOutgoing.filter((l) => (l.alias ?? l.raw_target).toLowerCase().includes(q) || (l.dst_path ?? '').toLowerCase().includes(q));
  });
  const visibleOutgoing = $derived(filteredOutgoing.slice(0, shownOutgoing));

  const hiddenBacklinks = $derived(backlinksRemaining(vault.backlinks.length, vault.backlinksTotal));

  const props = $derived.by(() => {
    const fm = vault.note?.meta.frontmatter;
    if (!fm || typeof fm !== 'object' || Array.isArray(fm)) return [] as [string, unknown][];
    return Object.entries(fm as Record<string, unknown>);
  });

  const OKF_FIELDS = new Set(['type', 'title', 'description', 'resource', 'tags', 'timestamp', 'generated', 'verified', 'sources', 'usage_window', 'status', 'stale_after', 'computation', 'executor', 'attester']);

  const outlineHeadings = $derived.by(() => {
    const counts = new Map<string, number>();
    return (vault.note?.meta.headings ?? []).map((h) => {
      const slug = slugifyHeading(h.text);
      const occ = counts.get(slug) ?? 0;
      counts.set(slug, occ + 1);
      const id = occ > 0 ? `h-${slug}--${occ + 1}` : `h-${slug}`;
      return { ...h, occ, id };
    });
  });

  function jumpToHeading(text: string, occ: number, line?: number): void {
    // Keep user in their current view mode (Read / Split / Edit) instead of forcing Read!
    vault.scrollToHeading(text, occ, line);
  }

  function openFinding(path: string, newTab = false): void {
    if (!path) return;
    if (/\.md$/i.test(path)) void vault.open(path, { newTab });
    else void vault.openFile(path, { newTab });
  }

  function parseWikiVal(s: string): string | null {
    const m = /^\[\[([^\]|#]+)(?:#[^\]|]*)?(?:\|[^\]]*)?\]\]$/.exec(s.trim());
    return m ? m[1].trim() : null;
  }

  const showPreview = (e: Event, path: string | null | undefined): void => {
    if (path && /\.md$/i.test(path)) linkPreview.show(e.currentTarget as Element, path);
  };
  const hidePreview = (): void => linkPreview.hide();
</script>

<div class="right">
  {#if vault.current?.okf && vault.note && !vault.note.meta.reserved}
    <section><h3 class="hdr">Knowledge provenance</h3><KnowledgeMetadata frontmatter={vault.note.meta.frontmatter} /></section>
  {/if}
  <section>
    <button type="button" class="hdr" aria-expanded={open.backlinks} onclick={() => toggleSection('backlinks')}>
      <span class="tri" class:open={open.backlinks}><Icon name="chevronRight" noflip size={12} /></span>
      Backlinks
      <span class="hdr-count"><Badge label={String(vault.backlinksTotal)} /></span>
    </button>
    {#if open.backlinks}
      {#if vault.backlinks.length > 8}
        <input dir="auto" class="input rp-filter" bind:value={backlinkFilter} placeholder="Filter backlinks…" aria-label="Filter backlinks" />
      {/if}
      <LoadState
        what="backlinks"
        variant="compact"
        loading={vault.backlinksLoading}
        error={vault.backlinksError || null}
        empty={vault.backlinks.length === 0}
        onretry={() => void vault.reloadBacklinks()}
      >
        {#snippet emptyView()}<div class="none">No linked mentions</div>{/snippet}
        {#if filteredBacklinks.length === 0 && backlinkFilter.trim()}
          <div class="none">
            {hiddenBacklinks > 0
              ? `No matches in the ${VAULT_INT_FMT.format(vault.backlinks.length)} loaded backlinks (${VAULT_INT_FMT.format(hiddenBacklinks)} more not yet loaded).`
              : 'No matching backlinks'}
          </div>
        {/if}
        {#each filteredBacklinks as bl (bl.path + bl.kind)}
          <button
            type="button"
            class="item"
            title={`${bl.path} (⌘-click for new tab)`}
            onclick={(e) => { hidePreview(); void vault.open(bl.path, { newTab: Boolean(e.metaKey || e.ctrlKey) }); }}
            onmouseenter={(e) => showPreview(e, bl.path)}
            onmouseleave={hidePreview}
            onfocus={(e) => showPreview(e, bl.path)}
            onblur={hidePreview}
          >
            <div class="t">{bl.title}</div>
            {#if bl.context}<div class="ctx">{bl.context}</div>{/if}
          </button>
        {/each}
        {#if hiddenBacklinks > 0}
          <button type="button" class="more" disabled={vault.loadingMoreBacklinks} onclick={() => void vault.loadMoreBacklinks()}>{vault.loadingMoreBacklinks ? 'Loading more backlinks…' : `Show more (${VAULT_INT_FMT.format(hiddenBacklinks)} more)`}</button>
        {/if}
      </LoadState>
    {/if}
  </section>

  <section>
    <button type="button" class="hdr" aria-expanded={open.outgoing} onclick={() => toggleSection('outgoing')}>
      <span class="tri" class:open={open.outgoing}><Icon name="chevronRight" noflip size={12} /></span>
      Outgoing links
      <span class="hdr-count"><Badge label={String(allOutgoing.length)} /></span>
    </button>
    {#if open.outgoing}
      {#if allOutgoing.length === 0}
        <div class="none">No outgoing links</div>
      {:else}
        {#if allOutgoing.length > 8}
          <input dir="auto" class="input rp-filter" bind:value={outgoingFilter} placeholder="Filter outgoing links…" aria-label="Filter outgoing links" />
        {/if}
        {#if visibleOutgoing.length === 0 && outgoingFilter.trim()}
          <div class="none">No matching links</div>
        {/if}
        {#each visibleOutgoing as l, i (i)}
          <button
            type="button"
            class="item"
            class:unresolved={!l.dst_path}
            title={l.dst_path ? `${l.dst_path} (⌘-click for new tab)` : `${l.raw_target} (missing note — click to create)`}
            onclick={(e) => openOrCreateOutgoing(l.dst_path, l.raw_target, Boolean(e.metaKey || e.ctrlKey))}
            onmouseenter={(e) => showPreview(e, l.dst_path)}
            onmouseleave={hidePreview}
            onfocus={(e) => showPreview(e, l.dst_path)}
            onblur={hidePreview}
          >
            <div class="t">
              {#if l.kind === 'embed'}<span class="embed-ic" title="Embedded"><Icon name="image" size={12} /></span>{/if}{l.alias ?? l.raw_target}
              {#if !l.dst_path}<Badge variant="outline" label="Unresolved" />{/if}
            </div>
          </button>
        {/each}
        {#if filteredOutgoing.length > shownOutgoing}
          <button type="button" class="more" onclick={() => (shownOutgoing += LIST_PAGE * 5)}>Show more ({filteredOutgoing.length - shownOutgoing} hidden)</button>
        {/if}
      {/if}
    {/if}
  </section>

  <section>
    <button type="button" class="hdr" aria-expanded={open.outline} onclick={() => toggleSection('outline')}>
      <span class="tri" class:open={open.outline}><Icon name="chevronRight" noflip size={12} /></span>
      Outline
      <span class="hdr-count"><Badge label={String(vault.note?.meta.headings.length ?? 0)} /></span>
    </button>
    {#if open.outline}
      {#if (vault.note?.meta.headings.length ?? 0) === 0}
        <div class="none">No headings in this note</div>
      {:else}
        {#each outlineHeadings as h, i (i)}
          <button
            type="button"
            class="item outline"
            class:active-h={vault.activeHeadingId === h.id}
            style="padding-inline-start: {10 + (h.level - 1) * 12}px"
            title={h.text}
            onclick={() => jumpToHeading(h.text, h.occ, h.line)}
          >
            <div class="t">{h.text}</div>
          </button>
        {/each}
      {/if}
    {/if}
  </section>

  <section>
    <button type="button" class="hdr" aria-expanded={open.props} onclick={() => toggleSection('props')}>
      <span class="tri" class:open={open.props}><Icon name="chevronRight" noflip size={12} /></span>
      Properties
      <span class="hdr-count"><Badge label={String(props.length)} /></span>
    </button>
    {#if open.props}
      {#if vault.note?.meta.content_index_status === 'size_limited'}
        <div class="none warn">Content indexing skipped: this note exceeds 4 MiB. Search by file name; the original file is unchanged.</div>
      {/if}
      {#if vault.note?.meta.parse_error}
        <div class="none warn">Frontmatter is not parseable YAML</div>
      {/if}
      {#key vault.notePath}<LazyMount lazy={PropertiesLazy} what="the properties" variant="compact" />{/key}
      <table class="props">
        <tbody>
          {#each props as [k, v] (k)}
            <tr class:okf={vault.current?.okf && OKF_FIELDS.has(k)}>
              <td class="k">{k}</td>
              <td class="v">
                {#if Array.isArray(v)}
                  <div class="prop-chips">
                    {#each v as item, idx (idx)}
                      {@const str = typeof item === 'string' ? item : JSON.stringify(item)}
                      {@const wiki = typeof item === 'string' ? parseWikiVal(item) : null}
                      {#if k === 'tags'}
                        <button type="button" class="prop-link" onclick={() => vault.searchTag(str.replace(/^#/, ''))}><Badge tone="accent" label={`#${str.replace(/^#/, '')}`} /></button>
                      {:else if wiki}
                        <button type="button" class="prop-link" onclick={(e) => openOrCreateOutgoing(null, wiki, Boolean(e.metaKey || e.ctrlKey))}><Badge tone="accent" label={wiki} title={wiki} /></button>
                      {:else}
                        <Badge variant="outline" label={str} title={str} />
                      {/if}
                    {/each}
                  </div>
                {:else if typeof v === 'string' && parseWikiVal(v)}
                  {@const wiki = parseWikiVal(v)!}
                  <button type="button" class="prop-link" onclick={(e) => openOrCreateOutgoing(null, wiki, Boolean(e.metaKey || e.ctrlKey))}><Badge tone="accent" label={wiki} title={wiki} /></button>
                {:else}
                  {typeof v === 'string' ? v : JSON.stringify(v)}
                {/if}
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    {/if}
  </section>

  {#if vault.current?.okf}
    <section>
      <button type="button" class="hdr" aria-expanded={open.okf} onclick={() => toggleSection('okf')}>
        <span class="tri" class:open={open.okf}><Icon name="chevronRight" noflip size={12} /></span>
        OKF
        {#if vault.okfReport}
          <span class="hdr-count">
            {#if vault.okfReport.conformant}
              <Badge tone="ok" title="Conformant"><Icon name="check" size={12} /></Badge>
            {:else}
              <Badge tone="bad" label={String(vault.okfReport.errors.length)} title={plural(vault.okfReport.errors.length, 'error')} />
            {/if}
          </span>
        {/if}
      </button>
      {#if open.okf}
        <div class="okf-actions">
          <button type="button" class="btn small" disabled={vault.okfBusy} onclick={() => void vault.validateOkf()}>
            {vault.okfBusy ? 'Working…' : 'Validate'}
          </button>
          <button type="button" class="btn small" disabled={vault.okfBusy} onclick={() => void vault.generateIndexes()} title="Write the index.md files OKF expects in each folder">
            Generate indexes
          </button>
        </div>
        {#if vault.okfReport}
          {#if vault.okfReport.conformant}
            <div class="none ok"><Icon name="check" size={12} /> OKF conformant ({vault.okfReport.checked_notes} notes)</div>
          {/if}
          {#each vault.okfReport.errors.slice(0, shownOkfErrors) as f, i (i)}
            <button type="button" class="item finding err" title={`Open ${f.path}`} onclick={(e) => openFinding(f.path, Boolean(e.metaKey || e.ctrlKey))}>
              <div class="t"><b>{f.rule}</b> {f.path}</div>
              <div class="ctx">{f.message}</div>
            </button>
          {/each}
          {#if vault.okfReport.errors.length > shownOkfErrors}
            <button type="button" class="more" onclick={() => (shownOkfErrors += OKF_PAGE * 2)}>
              Show more errors ({VAULT_INT_FMT.format(vault.okfReport.errors.length - shownOkfErrors)} hidden)
            </button>
          {/if}
          {#each vault.okfReport.warnings.slice(0, shownOkfWarnings) as f, i (i)}
            <button type="button" class="item finding warn" title={`Open ${f.path}`} onclick={(e) => openFinding(f.path, Boolean(e.metaKey || e.ctrlKey))}>
              <div class="t"><b>{f.rule}</b> {f.path}</div>
              <div class="ctx">{f.message}</div>
            </button>
          {/each}
          {#if vault.okfReport.warnings.length > shownOkfWarnings}
            <button type="button" class="more" onclick={() => (shownOkfWarnings += OKF_PAGE * 2)}>
              Show more warnings ({VAULT_INT_FMT.format(vault.okfReport.warnings.length - shownOkfWarnings)} hidden)
            </button>
          {/if}
        {/if}
      {/if}
    </section>
  {/if}

  <section>
    <button type="button" class="hdr" aria-expanded={open.knowledge} onclick={() => toggleSection('knowledge')}>
      <span class="tri" class:open={open.knowledge}><Icon name="chevronRight" noflip size={12} /></span>
      Knowledge tools
    </button>
    {#if open.knowledge}
      <LazyMount lazy={KnowledgeOpsLazy} what="knowledge tools" variant="compact" />
    {/if}
  </section>
</div>

<style>
  .right { height: 100%; overflow-y: auto; padding: 8px; display: flex; flex-direction: column; gap: 4px; }
  section { border-bottom: 1px solid var(--border); padding-bottom: 6px; }
  .hdr {
    display: flex; align-items: center; gap: 6px; width: 100%; background: none; border: none;
    color: var(--text); font-size: var(--fs-s); font-weight: 600; padding: 6px 4px; cursor: pointer;
  }
  .tri { display: inline-flex; transition: transform var(--dur-fast); color: var(--text-dim); }
  .tri.open { transform: rotate(90deg); }
  .hdr-count { margin-inline-start: auto; display: inline-flex; }
  .rp-filter { width: 100%; box-sizing: border-box; margin: 2px 0 6px; padding: 4px 8px; font-size: var(--fs-xs); }
  .item {
    display: block; width: 100%; text-align: start; background: none; border: none;
    border-radius: var(--radius-s); padding: 4px 8px; cursor: pointer; color: var(--text);
  }
  .item:hover { background: var(--hover); }
  .item:disabled { cursor: default; }
  .item.active-h { background: var(--accent-soft); color: var(--accent-text); font-weight: 600; }
  .item .t { font-size: var(--fs-s); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .item .ctx { font-size: var(--fs-xs); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .item.unresolved .t { color: var(--text-dim); }
  .none { font-size: var(--fs-xs); color: var(--text-dim); padding: 4px 8px; }
  .none.ok { color: var(--success); display: flex; align-items: center; gap: 4px; }
  .none.warn { color: var(--warning); }
  .props { width: 100%; font-size: var(--fs-xs); border-collapse: collapse; }
  .props td { padding: 4px 6px; vertical-align: top; border-top: 1px solid var(--border); word-break: break-word; }
  .props .k { color: var(--text-dim); white-space: nowrap; }
  .props tr.okf .k { color: var(--accent-text); }
  .prop-chips { display: flex; flex-wrap: wrap; gap: 4px; }
  .prop-link { min-inline-size: 0; padding: 0; border: 0; background: none; cursor: pointer; }
  .prop-link:hover { filter: brightness(1.08); }
  .okf-actions { display: flex; gap: 6px; padding: 2px 4px 6px; }
  .embed-ic { display: inline-flex; vertical-align: -1px; margin-inline-end: 4px; color: var(--text-dim); }
  .finding.err .t b { color: var(--danger); }
  .finding.warn .t b { color: var(--warning); }
  .more {
    display: block; margin: 4px 10px 8px; padding: 4px 8px; border: 1px solid var(--border);
    border-radius: var(--radius-s); background: transparent; color: var(--text-dim); font: inherit; font-size: var(--fs-s); cursor: pointer;
  }
  .more:hover { background: var(--hover); color: var(--text); }
</style>
