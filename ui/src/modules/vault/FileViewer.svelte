<script lang="ts">
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { VAULT_INT_FMT } from './graphTruncation';
  // Non-markdown file viewer for the vault center pane — "prebuilt viewers"
  // for everything agents drop next to the notes: OpenAPI specs (json/yaml)
  // get a structured API view, JSON pretty-prints, CSV/TSV render as tables,
  // images/PDF display inline, and everything else falls back to
  // syntax-highlighted code. Content is loaded by the store (vault.openFile).
  import { onMount, untrack } from 'svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import Icon from '../../lib/components/Icon.svelte';
  import Notice from '../../lib/components/Notice.svelte';
  import VirtualList from '../../lib/components/VirtualList.svelte';
  import { copyWithToast } from '../../lib/clipboard';
  import { formatBytes } from '../../lib/metric-format';
  import { formatHtml } from '../../lib/formatHtml';
  import { ensureHljs, highlightLine, langFromPath, onHljsLanguageLoaded } from '../../lib/hl';
  import { ui } from '../../lib/stores/ui.svelte';
  import { isolatedPage } from '../../lib/render/isolatedPage';
  import { renderD2 } from '../canvas/d2';
  import OpenApiView from './OpenApiView.svelte';
  import { vault } from './vault.svelte';
  import { RICH_TEXT_MAX } from './vaultFileRead';

  const path = $derived(vault.filePath ?? '');
  const parts = $derived(path ? path.split('/') : []);
  const name = $derived(parts[parts.length - 1] ?? path);
  const ext = $derived(name.includes('.') ? (name.split('.').pop()?.toLowerCase() ?? '') : '');

  const IMG = new Set(['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg', 'avif', 'bmp', 'ico']);
  const isImage = $derived(IMG.has(ext));
  const isPdf = $derived(ext === 'pdf');

  // Files past the rich-view budget (parse/pretty-print/highlight would freeze
  // the webview) render in a virtualized plain-text viewer instead.
  const isLarge = $derived(!isImage && !isPdf && vault.fileSize > RICH_TEXT_MAX);

  // .html renders in a sandboxed iframe (mockups/reference views agents drop in
  // the vault) with a Source toggle. Defaults to sandbox="" (scripts off,
  // matching Product MockupViewer & Design Hall ArtifactStage); an explicit
  // per-file toggle opts into allow-scripts (still no allow-same-origin).
  const isHtml = $derived(ext === 'html' || ext === 'htm');
  let allowScripts = $state(false);

  // .d2 files render as diagrams (WASM, lazy) with a Source toggle — d2 is the
  // preferred format for data-model diagrams (sql_table), so agents drop these
  // next to the notes.
  const isD2 = $derived(ext === 'd2');
  let d2Svg = $state<string | null>(null);
  let d2Error = $state<string | null>(null);
  let d2Seq = 0;
  let d2Path = '';
  $effect(() => {
    const text = vault.fileText;
    const dark = ui.resolvedScheme === 'dark';
    // The same file saved again keeps its diagram up until the new one is drawn.
    if (d2Path !== path || !isD2 || text == null) { d2Svg = null; d2Error = null; }
    d2Path = path;
    if (!isD2 || isLarge || text == null) return;
    const seq = ++d2Seq;
    const id = `vault-d2-file-${seq}`;
    void renderD2(id, text, { dark, isStale: () => seq !== d2Seq || vault.fileText !== text }).then(({ svg, error }) => {
      if (seq !== d2Seq || vault.fileText !== text) return; // superseded by theme switch or file switch
      d2Svg = svg ?? null;
      d2Error = error ?? null;
    });
    return () => {
      d2Seq++;
    };
  });

  // Re-render highlighted lines once hljs or an on-demand extended grammar arrives.
  let hlReady = $state(false);
  let hlGen = $state(0);
  onMount(() => void ensureHljs().then(() => (hlReady = true)).catch(() => {}));
  $effect(() => onHljsLanguageLoaded(() => (hlGen += 1)));

  let yamlParseFn = $state.raw<((src: string) => unknown) | null>(null);
  $effect(() => {
    if ((ext !== 'yaml' && ext !== 'yml') || isLarge || yamlParseFn) return;
    let aborted = false;
    void import('yaml').then((m) => { if (!aborted) yamlParseFn = m.parse; }).catch(() => {});
    return () => { aborted = true; };
  });

  /** json/yaml parsed (null = not parseable / not structured). */
  const parsed = $derived.by(() => {
    if (isLarge) return null;
    const text = vault.fileText;
    if (text == null) return null;
    try {
      if (ext === 'json') { const r = safeJsonParseResult(text); return r.ok ? r.value : undefined; }
      if ((ext === 'yaml' || ext === 'yml') && yamlParseFn) return yamlParseFn(text);
    } catch {
      /* malformed — fall through to the code view */
    }
    return null;
  });

  const openapi = $derived.by(() => {
    const p = parsed;
    if (p && typeof p === 'object' && ('openapi' in p || 'swagger' in p) && 'paths' in p) {
      return p as Record<string, unknown>;
    }
    return null;
  });
  /** OpenAPI/D2/HTML: toggle between the rendered view and the raw source. */
  let showRaw = $state(false);
  let bigFormatTimer: ReturnType<typeof setTimeout> | null = null;
  $effect(() => {
    void path;
    showRaw = false;
    allowScripts = false;
    bigPretty = null;
    bigPrettyError = '';
    bigFormatting = false;
    if (bigFormatTimer) {
      clearTimeout(bigFormatTimer);
      bigFormatTimer = null;
    }
  });
  $effect(() => () => {
    if (bigFormatTimer) clearTimeout(bigFormatTimer);
  });

  // The open file changed on disk: a pretty-printed copy is redone from the new text.
  let prettyOf: string | null = null;
  $effect(() => {
    const text = vault.fileText;
    if (bigPretty === null) { prettyOf = null; return; }
    if (prettyOf !== null && prettyOf !== text) untrack(formatBigJson);
    prettyOf = text;
  });

  // A new version of a page or PDF on screen waits for a click: its frame would reload and
  // lose the reader's place. Without the frame (the source, a large file) it is shown at once.
  const framed = $derived(isPdf ? vault.fileBlobUrl !== null : isHtml && !isLarge && !showRaw && vault.fileText !== null);
  $effect(() => { if (vault.fileUpdate && !framed) untrack(() => vault.showFileUpdate()); });

  // Lazy JSON pretty-print: skip stringifying while an OpenAPI spec is rendered visually.
  const prettyJson = $derived(
    ext === 'json' && parsed !== null && (!openapi || showRaw) ? JSON.stringify(parsed, null, 2) : null,
  );

  // -- CSV / TSV → table (quote-aware, bounded) --------------------------------
  const CSV_MAX_ROWS = 5000;
  function parseCsv(text: string, sep: string): string[][] {
    const rows: string[][] = [];
    let row: string[] = [];
    let cell = '';
    let inQ = false;
    for (let i = 0; i < text.length; i++) {
      const c = text[i];
      if (inQ) {
        if (c === '"') {
          if (text[i + 1] === '"') {
            cell += '"';
            i++;
          } else inQ = false;
        } else cell += c;
      } else if (c === '"') {
        inQ = true;
      } else if (c === sep) {
        row.push(cell);
        cell = '';
      } else if (c === '\n' || c === '\r') {
        if (c === '\r' && text[i + 1] === '\n') i++;
        row.push(cell);
        cell = '';
        rows.push(row);
        row = [];
        if (rows.length > CSV_MAX_ROWS) break;
      } else cell += c;
    }
    if (cell.length > 0 || row.length > 0) {
      row.push(cell);
      rows.push(row);
    }
    return rows;
  }

  const csvRows = $derived.by(() => {
    if (isLarge) return null;
    if (ext !== 'csv' && ext !== 'tsv') return null;
    const text = vault.fileText;
    if (!text) return null;
    const rows = parseCsv(text, ext === 'tsv' ? '\t' : ',');
    return rows.length > 0 ? rows : null;
  });
  const csvTruncated = $derived((csvRows?.length ?? 0) > CSV_MAX_ROWS);
  // V6: a 5k-row × N-column table used to mount every cell at once. Mount a
  // page of rows and grow on demand (a real <table> keeps column sizing and
  // the sticky header, which a fixed-height row window would break).
  const CSV_PAGE = 200;
  let csvShown = $state(CSV_PAGE);
  $effect(() => {
    void path;
    csvShown = CSV_PAGE;
  });
  const csvBody = $derived(csvRows ? csvRows.slice(1, 1 + csvShown) : []);
  const csvHidden = $derived(Math.max(0, (csvRows?.length ?? 1) - 1 - csvShown));

  // -- highlighted code fallback -------------------------------------------------
  const CODE_MAX_LINES = 10_000;
  /** Past this many lines the code view is windowed and highlights only the
   *  rows on screen (V6: 10k lines were highlighted eagerly into one <pre>). */
  const CODE_VIRTUAL_FROM = 1500;
  const CODE_ROW_H = 20;
  const codeHtml = $derived.by(() => {
    void hlReady;
    void hlGen;
    if (isImage || isPdf || isLarge) return null;
    if (openapi && !showRaw) return null;
    if (isD2 && !showRaw && d2Svg) return null;
    if (isHtml && !showRaw) return null;
    if (csvRows) return null;
    let text = prettyJson ?? vault.fileText;
    if (text == null) return null;
    if (isHtml) {
      // Agents save mockups minified (one huge line) — pretty-print for display.
      try {
        text = formatHtml(text);
      } catch {
        /* best-effort — show as saved */
      }
    }
    const lang = ext === 'json' ? 'json' : langFromPath(path);
    const lines = text.split('\n');
    if (lines.length > CODE_VIRTUAL_FROM) {
      return { html: null, lines, lang, truncated: false, total: lines.length };
    }
    const shown = lines.slice(0, CODE_MAX_LINES);
    return {
      html: shown.map((l) => highlightLine(l, lang)).join('\n'),
      lines: null,
      lang,
      truncated: lines.length > CODE_MAX_LINES,
      total: lines.length,
    };
  });

  const codeLines = $derived(codeHtml?.lines ?? null);
  const codeLang = $derived(codeHtml?.lang ?? null);

  // -- large files: virtualized plain text ---------------------------------------
  // Long lines (minified JSON is one giant line) are chunked so every row has a
  // bounded width; row count is capped so the sizer never exceeds the browser's
  // max element height (~33.5M px in WebKit).
  const BIG_LINE_CHUNK = 2000;
  const BIG_MAX_ROWS = 1_500_000;
  const BIG_ROW_H = 18;
  /** Pretty-printing is opt-in (a click) — parse+stringify of a huge JSON blocks
   * for seconds and roughly triples memory, so cap where we offer it. */
  const BIG_PRETTY_MAX = 64_000_000;
  let bigPretty = $state<string | null>(null);
  let bigPrettyError = $state('');
  let bigFormatting = $state(false);
  const canPrettyBig = $derived(
    isLarge && ext === 'json' && bigPretty === null && vault.fileSize <= BIG_PRETTY_MAX,
  );
  function formatBigJson(): void {
    const text = vault.fileText;
    const targetPath = path;
    if (text == null || bigFormatting) return;
    bigFormatting = true;
    bigPrettyError = '';
    // Let the button repaint to its "Formatting…" state before we block.
    if (bigFormatTimer) clearTimeout(bigFormatTimer);
    bigFormatTimer = setTimeout(() => {
      bigFormatTimer = null;
      if (path !== targetPath || vault.fileText !== text) return;
      try {
        const r = safeJsonParseResult(text);
        if (!r.ok) throw r.error;
        bigPretty = JSON.stringify(r.value, null, 2);
      } catch (e) {
        bigPretty = null;
        bigPrettyError = loadErrorText(e);
      } finally {
        bigFormatting = false;
      }
    }, 30);
  }

  const bigLines = $derived.by(() => {
    if (!isLarge) return null;
    const text = bigPretty ?? vault.fileText;
    if (text == null) return null;
    const rows: string[] = [];
    let truncated = false;
    outer: for (const line of text.split('\n')) {
      if (line.length <= BIG_LINE_CHUNK) {
        rows.push(line);
        if (rows.length >= BIG_MAX_ROWS) {
          truncated = true;
          break;
        }
      } else {
        for (let i = 0; i < line.length; i += BIG_LINE_CHUNK) {
          rows.push(line.slice(i, i + BIG_LINE_CHUNK));
          if (rows.length >= BIG_MAX_ROWS) {
            truncated = true;
            break outer;
          }
        }
      }
    }
    return { rows, truncated };
  });
</script>

<div class="file-view">
  <header>
    <nav class="crumbs" aria-label="File path">
      {#each parts as part, i (i)}
        {#if i < parts.length - 1}
          <button type="button" class="c dim crumb-btn" title="Reveal folder in files" onclick={() => void vault.revealInTree(parts.slice(0, i + 1).join('/'))}>{part}</button><span class="sep">/</span>
        {:else}
          <button type="button" class="c crumb-btn" title="Reveal file in files" onclick={() => void vault.revealInTree(path)}>{part}</button>
        {/if}
      {/each}
    </nav>
    <div class="fv-acts">
      {#if vault.fileSize > 0}<span class="fv-size">{formatBytes(vault.fileSize)}</span>{/if}
      <button type="button" class="mode-btn" title={`Copy ![[${path}]]`} onclick={() => void copyWithToast(`![[${path}]]`, 'embed')}>
        <Icon name="copy" size={12} /> Copy embed
      </button>
      {#if !isLarge && isHtml && !showRaw}
        <label class="fv-toggle" title="Run scripts inside the sandboxed iframe">
          <input type="checkbox" bind:checked={allowScripts} />
          Enable interactivity
        </label>
      {/if}
      {#if !isLarge && (openapi || (isD2 && d2Svg) || isHtml)}
        <button type="button" class="mode-btn" onclick={() => (showRaw = !showRaw)}>
          <Icon name={showRaw ? 'eye' : 'function'} size={13} />
          {showRaw ? (openapi ? 'Spec view' : isHtml ? 'Preview' : 'Diagram') : 'Source'}
        </button>
      {/if}
    </div>
  </header>

  {#if !isLarge && isHtml && !showRaw && allowScripts}
    <div class="fv-warn">
      <Icon name="info" size={13} />
      Interactivity is ON — this HTML file’s scripts run inside a sandboxed iframe (no same-origin access). Only enable for files you trust.
    </div>
  {/if}

  {#if vault.fileUpdate && framed}
    <Notice announce="This file changed." action={{ label: 'Reload', onclick: () => vault.showFileUpdate(), testid: 'vault-file-reload' }} testid="vault-file-changed">This file changed.</Notice>
  {/if}

  <div class="body">
    {#if vault.fileLoading}
      <LoadState what="the file" loading empty />
    {:else if vault.fileError}
      <LoadState what="the file" variant="compact" error={vault.fileError} empty onretry={() => void vault.openFile(path)} />
    {:else if isImage && vault.fileBlobUrl}
      <div class="img-wrap">
        <img src={vault.fileBlobUrl} alt={name} />
      </div>
    {:else if isPdf && vault.fileBlobUrl}
      <iframe class="pdf" src={vault.fileBlobUrl} title={name}></iframe>
    {:else if bigLines}
      <div class="big-bar">
        <span class="dim">
          Large file ({(vault.fileSize / 1024 / 1024).toFixed(1)} MB) — plain text view
        </span>
        {#if canPrettyBig || bigFormatting}
          <button class="mode-btn" onclick={formatBigJson} disabled={bigFormatting}>
            <Icon name="function" size={13} />
            {bigFormatting ? 'Formatting…' : 'Pretty-print JSON'}
          </button>
        {/if}
        {#if bigPrettyError}
          <span class="err">Not valid JSON: {bigPrettyError}</span>
        {/if}
      </div>
      <VirtualList items={bigLines.rows} estimateHeight={BIG_ROW_H} class="big-lines" findText={(line: string) => line}>
        {#snippet row(line: string)}<div class="big-ln">{line}</div>{/snippet}
      </VirtualList>
      {#if bigLines.truncated}
        <div class="notice">Showing the first {VAULT_INT_FMT.format(BIG_MAX_ROWS)} lines.</div>
      {/if}
    {:else if isHtml && !showRaw && vault.fileText != null}
      {#if allowScripts}
        {#key vault.fileText}
          <iframe class="html-frame" sandbox="allow-scripts" title={name} use:isolatedPage={{ page: vault.fileText }}></iframe>
        {/key}
      {:else}
        <iframe class="html-frame" sandbox="" srcdoc={vault.fileText} title={name}></iframe>
      {/if}
    {:else if isD2 && !showRaw && d2Svg}
      <div class="d2-wrap">{@html d2Svg}</div>
    {:else if isD2 && !showRaw && d2Error}
      <div class="notice err">Diagram error: {d2Error}</div>
      <pre class="code"><code class="hljs">{vault.fileText}</code></pre>
    {:else if openapi && !showRaw}
      <OpenApiView spec={openapi} />
    {:else if csvRows}
      <div class="table-wrap">
        <table>
          <thead>
            <tr>
              {#each csvRows[0] as h, i (i)}<th>{h}</th>{/each}
            </tr>
          </thead>
          <tbody>
            {#each csvBody as r, ri (ri)}
              <tr>
                {#each r as cell, ci (ci)}<td>{cell}</td>{/each}
              </tr>
            {/each}
          </tbody>
        </table>
        {#if csvHidden > 0}
          <button class="mode-btn more-rows" onclick={() => (csvShown += CSV_PAGE * 5)}>
            Show {VAULT_INT_FMT.format(Math.min(csvHidden, CSV_PAGE * 5))} more rows ({VAULT_INT_FMT.format(csvHidden)} hidden)
          </button>
        {/if}
        {#if csvTruncated}
          <div class="notice">Showing the first {CSV_MAX_ROWS} rows.</div>
        {/if}
      </div>
    {:else if codeLines}
      <VirtualList items={codeLines} estimateHeight={CODE_ROW_H} class="code-lines hljs" findText={(line: string) => line}>
        {#snippet row(line: string)}<div class="code-ln">{@html highlightLine(line, codeLang)}</div>{/snippet}
      </VirtualList>
    {:else if codeHtml}
      <pre class="code"><code class="hljs">{@html codeHtml.html}</code></pre>
      {#if codeHtml.truncated}
        <div class="notice">Showing {CODE_MAX_LINES} of {codeHtml.total} lines.</div>
      {/if}
    {:else}
      <div class="notice">No preview available for this file.</div>
    {/if}
  </div>
</div>

<style>
  .file-view {
    display: flex;
    flex-direction: column;
    min-height: 0;
    height: 100%;
  }
  header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 8px 14px;
    border-bottom: 1px solid var(--border);
  }
  .crumbs { display: flex; align-items: center; gap: 4px; font-size: var(--fs-s); overflow: hidden; white-space: nowrap; min-width: 0; }
  .crumb-btn { background: none; border: none; padding: 0; color: inherit; font: inherit; cursor: pointer; text-align: start; }
  .crumb-btn:hover { color: var(--accent-text); text-decoration: underline; }
  .fv-acts { display: flex; align-items: center; gap: 8px; flex-shrink: 0; }
  .fv-size { font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; }
  .c.dim,
  .sep {
    color: var(--text-dim);
  }
  .mode-btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    background: none;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
    padding: 4px 10px;
    cursor: pointer;
    font-size: var(--fs-s);
    white-space: nowrap;
  }
  .mode-btn:hover {
    background: var(--hover);
  }
  .body {
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: flex;
    flex-direction: column;
  }
  .notice {
    padding: 14px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .notice.err {
    color: var(--danger);
  }
  .img-wrap {
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 20px;
    flex: 1;
  }
  .img-wrap img {
    max-width: 100%;
    max-height: 100%;
    border-radius: var(--radius-m);
  }
  .d2-wrap {
    /* d2 renders theme-aware (dark themeID in dark mode) — no forced bg. */
    display: flex;
    justify-content: center;
    padding: 20px;
    overflow: auto;
    flex: 1;
  }
  .d2-wrap :global(svg) {
    max-width: 100%;
    height: auto;
  }
  .pdf {
    flex: 1;
    border: none;
    min-height: 0;
  }
  .html-frame {
    flex: 1;
    border: none;
    min-height: 0;
    /* Mockups usually assume a light page; srcdoc iframes are transparent. */
    background: #fff; /* ui-guards: allow — rendered HTML file canvas (the page’s own white page) */
  }
  .table-wrap {
    padding: 12px 14px;
    overflow: auto;
  }
  table {
    border-collapse: collapse;
    font-size: var(--fs-s);
  }
  th,
  td {
    border: 1px solid var(--border);
    padding: 4px 10px;
    text-align: start;
    white-space: nowrap;
    max-width: 380px;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  th {
    position: sticky;
    top: 0;
    background: var(--surface-2);
  }
  .code {
    margin: 0;
    padding: 14px 18px 40px;
    font-size: var(--fs-s);
    line-height: 1.55;
    overflow: auto;
    flex: 1;
  }
  .big-bar {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 14px;
    font-size: var(--fs-s);
    border-bottom: 1px solid var(--border);
  }
  .big-bar .dim {
    color: var(--text-dim);
  }
  .big-bar .err {
    color: var(--danger);
  }
  .file-view :global(.big-lines) {
    flex: 1;
    min-height: 0;
    padding: 8px 14px 40px;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  /* Let long rows extend the scroll width instead of being clipped to the pane. */
  .file-view :global(.big-lines .vlist-win) {
    inset-inline-end: auto;
    min-width: 100%;
  }
  .big-ln {
    white-space: pre;
    height: 18px;
    line-height: 18px;
  }
  .file-view :global(.code-lines) {
    flex: 1;
    min-height: 0;
    padding: 14px 18px 40px;
    font-family: var(--font-mono);
    font-size: var(--fs-s);
  }
  .file-view :global(.code-lines .vlist-win) {
    inset-inline-end: auto;
    min-width: 100%;
  }
  .code-ln {
    white-space: pre;
    height: 20px;
    line-height: 20px;
  }
  .more-rows {
    margin-top: 8px;
  }
  .fv-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    cursor: pointer;
    white-space: nowrap;
  }
  .fv-toggle input {
    cursor: pointer;
  }
  .fv-warn {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 6px 14px;
    font-size: var(--fs-xs);
    color: var(--warning);
    background: var(--warning-soft);
    border-bottom: 1px solid var(--border);
    flex-shrink: 0;
    line-height: 1.4;
  }
</style>
