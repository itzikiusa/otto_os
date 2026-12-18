<script lang="ts" module>
  import { getDateTimeFormat } from '../../../../lib/intlCache';
  import type { TimeMode } from './logViewState.svelte';

  export interface RowCtx {
    time: TimeMode;
    /** Unix ms the build's log starts at (elapsed timestamps). */
    start?: number;
    q: string;
    matchCase: boolean;
    /** The line of the current search hit. */
    hitLine: number;
  }

  const TAGS: Record<string, string> = {
    shell: 'SH', command: 'SH', http: 'HTTP', json: 'JSON', yaml: 'YAML', file: 'FILE', docker_build: 'DOCKER', docker_push: 'DOCKER',
    tests: 'TEST', frontend: 'BUILD', stack: 'TRACE', fields: 'INFO', app_log: 'LOG', git: 'GIT', input: 'INPUT', k8s: 'K8S',
    loop: 'LOOP', setup: 'SETUP', echo: 'ECHO', sleep: 'SLEEP', step: 'STEPS', marker: 'STEP', group: 'GROUP', table: 'TABLE', plain: 'LOG',
  };

  const LOG_TIME_FMT = getDateTimeFormat([], { hour: '2-digit', minute: '2-digit', second: '2-digit', hour12: false });
</script>

<script lang="ts">
  // One row of the structured log (design §4.1–4.3): a stage, a block header
  // (kind tag, what ran, the outcome on the right), or one row of an open
  // block's body as its renderer laid it out. Rows that stand for something
  // not loaded yet ask for it once they are mounted (= scrolled into view).
  import type { Snippet } from 'svelte';
  import Icon from '../../../../lib/components/Icon.svelte';
  import StatusGlyph, { type GlyphStatus } from '../../../../lib/components/StatusGlyph.svelte';
  import Badge from '../../../../lib/components/Badge.svelte';
  import Skeleton from '../../../../lib/components/Skeleton.svelte';
  import LoadState from '../../../../lib/components/LoadState.svelte';
  import type { BadgeTone } from '../../../../lib/status';
  import { highlightLine } from '../../../../lib/hl';
  import { openExternal } from '../../../../lib/external';
  import { router } from '../../../../lib/router.svelte';
  import { pluralNoun } from '../../../../lib/plural';
  import { INT_FMT } from '../../../../lib/dateFmt';
  import type { JenkinsLogBlock, JenkinsLogStage } from '../../../../lib/api/types';
  import { durationText } from '../jenkinsModel';
  import { lineSpans, markSpans, type Span } from './ansi';
  import type { Row } from './logRows';
  import { hl, wantLang, type LogModel } from './logModel.svelte';
  interface Props {
    row: Row;
    model: LogModel;
    ctx: RowCtx;
    ontoggle: (row: Row, alt: boolean) => void;
    /** builder jinput's approval card for an input step (default: a one-line summary). */
    inputCard?: Snippet<[Record<string, unknown>]>;
  }
  let { row, model, ctx, ontoggle, inputCard }: Props = $props();

  function stageGlyph(s: JenkinsLogStage): GlyphStatus {
    return s.status === 'failed' ? 'failed' : s.status === 'running' ? 'running' : s.status === 'waiting' ? 'approval' : s.status === 'unstable' ? 'needs' : s.status === 'skipped' || s.status === 'aborted' ? 'idle' : 'success';
  }
  const badgeTone = (t: string | undefined): BadgeTone => (t === 'danger' ? 'bad' : t === 'warning' ? 'warn' : t === 'success' ? 'ok' : t === 'info' ? 'info' : 'neutral');
  const blockTone = (b: JenkinsLogBlock) => (b.status === 'failed' ? 'danger' : b.status === 'warning' ? 'warning' : b.status === 'running' ? 'info' : b.status === 'waiting' ? 'warning' : '');

  function clock(ms: number | undefined): string {
    if (ms === undefined || !Number.isFinite(ms)) return '';
    if (ctx.time === 'elapsed' && ctx.start !== undefined) {
      const s = Math.max(0, Math.round((ms - ctx.start) / 1000));
      const h = Math.floor(s / 3600);
      const m = Math.floor((s % 3600) / 60);
      return `+${h ? `${h}:${String(m).padStart(2, '0')}` : m}:${String(s % 60).padStart(2, '0')}`;
    }
    const d = new Date(ms);
    return Number.isNaN(d.getTime()) ? '' : LOG_TIME_FMT.format(d);
  }

  function spans(text: string): Span[] {
    const s = lineSpans(text);
    return ctx.q ? markSpans(s, ctx.q, ctx.matchCase) : s;
  }

  /** A span's text cut at the file:line references that open in the IDE. */
  function pieces(t: string): { text: string; route?: string }[] {
    const links = model.fileLinks(t);
    if (!links.length) return [{ text: t }];
    const out: { text: string; route?: string }[] = [];
    let at = 0;
    for (const l of links) {
      if (l.start > at) out.push({ text: t.slice(at, l.start) });
      out.push({ text: t.slice(l.start, l.end), route: l.route });
      at = l.end;
    }
    if (at < t.length) out.push({ text: t.slice(at) });
    return out;
  }

  /** Ask for what this row stands for, once it is on screen. */
  function need(node: HTMLElement) {
    const r = row;
    if (r.t === 'more') void (r.stage < 0 ? model.moreFilter() : model.needPage(r.stage, r.offset));
    else if (r.t === 'wait') void model.needBody(r.block);
    else if (r.t === 'body' && r.body.r === 'line' && !model.line(r.body.line)) void model.needLines(r.body.line);
    void node;
  }

  const lineNo = $derived(row.t === 'body' && row.body.r === 'line' ? row.body.line : row.t === 'hit' ? row.line : -1);
  const loaded = $derived(row.t === 'body' && row.body.r === 'line' ? model.line(row.body.line) : undefined);
  const lang = $derived(row.t === 'body' && row.body.r === 'line' ? row.body.lang : undefined);
  $effect(() => {
    if (lang) wantLang(lang);
  });
  const codeHtml = $derived(lang && loaded ? (void hl.v, highlightLine(loaded.text, lang)) : '');
  const indent = $derived(`calc(${row.depth} * var(--log-indent))`);
</script>

{#snippet text(t: string)}
  {#each spans(t) as s, i (i)}
    {#if s.href}<a class="lk {s.cls ?? ''}" class:mark={s.mark} href={s.href} onclick={(e) => { e.preventDefault(); void openExternal(s.href!); }}>{s.text}</a>{:else}{#each pieces(s.text) as p, j (j)}{#if p.route}<a class="lk {s.cls ?? ''}" class:mark={s.mark} href="#/{p.route}" title="Open in the IDE" data-testid="jk-log-file-link" onclick={(e) => { e.preventDefault(); router.go(p.route!); }}>{p.text}</a>{:else}<span class={s.cls} class:mark={s.mark}>{p.text}</span>{/if}{/each}{/if}
  {/each}
{/snippet}

{#if row.t === 'stage'}
  {@const s = row.stage}
  <button type="button" class="lr stage" class:failed={s.status === 'failed'} style:padding-inline-start={indent} aria-expanded={row.open} onclick={(e) => ontoggle(row, e.altKey)} data-testid="jk-log-stage-row" data-stage={s.id}>
    <Icon name={row.open ? 'chevronDown' : 'chevronRight'} size={12} />
    <StatusGlyph status={stageGlyph(s)} size={14} />
    <span class="name" dir="auto">{s.name}</span>
    {#if s.errors}<span class="count danger" title="Error lines">{s.errors} err</span>{/if}
    <span class="grow"></span>
    {#if s.start_ms && ctx.time !== 'off'}<span class="meta mono">{clock(s.start_ms)}</span>{/if}
    {#if s.status === 'failed' && s.start_ms && s.end_ms}<span class="dur danger">failed after {durationText(s.end_ms - s.start_ms)}</span>
    {:else if s.start_ms && s.end_ms}<span class="dur">{durationText(s.end_ms - s.start_ms)}</span>
    {:else if s.status === 'skipped'}<span class="dur">not run</span>
    {:else if s.status === 'aborted'}<span class="dur">aborted</span>{/if}
  </button>
{:else if row.t === 'block'}
  {@const b = row.block}
  <div class="lr block tone-{blockTone(b)}" style:padding-inline-start={indent} data-testid="jk-log-block-row" data-block={b.id} data-kind={b.kind}>
    <button type="button" class="hit-area" aria-expanded={row.open} onclick={(e) => ontoggle(row, e.altKey)}>
      <Icon name={row.open ? 'chevronDown' : 'chevronRight'} size={12} />
      <span class="head">
        <Badge tone={b.status === 'failed' ? 'bad' : 'accent'} label={TAGS[b.kind] ?? b.kind.toUpperCase()} />
        <span class="title mono" dir="auto">{b.title}</span>
      </span>
      <!-- The outcome: on the right; its own line on a phone. -->
      <span class="outcome">
        {#if b.errors}<span class="count danger">{b.errors} err</span>{/if}
        {#if b.warnings}<span class="count warning">{b.warnings} warn</span>{/if}
        {#if b.summary}<span class="summary mono tone-{blockTone(b)}">{b.summary}</span>{/if}
        <span class="dur">{INT_FMT.format(b.lines[1] - b.lines[0])} {pluralNoun(b.lines[1] - b.lines[0], 'line')}{b.duration_ms ? ` · ${durationText(b.duration_ms)}` : ''}</span>
      </span>
    </button>
    {#if b.oversize && !model.forced.has(b.id)}
      <button type="button" class="btn small ghost" onclick={() => model.formatAnyway(b.id)} title="This block is over the formatting size; it is shown as plain lines">Format anyway</button>
    {/if}
  </div>
{:else if row.t === 'more'}
  <div class="lr note" style:padding-inline-start={indent} {@attach need}><Skeleton rows={1} height={16} label="Loading more blocks" /></div>
{:else if row.t === 'wait'}
  {@const err = model.bodyErrors.get(row.block)}
  <div class="lr note" style:padding-inline-start={indent} {@attach need}>
    {#if err}<LoadState variant="compact" what="this block" error={err} onretry={() => void model.needBody(row.block, true)} empty />{:else}<Skeleton rows={1} height={16} label="Loading the block" />{/if}
  </div>
{:else if row.t === 'ctx'}
  <div class="lr ctx" data-testid="jk-log-ctx">
    {#if row.path}<span class="meta">{row.path}</span>{/if}
    {#if row.block}<Badge tone="accent" label={TAGS[row.block.kind] ?? row.block.kind} /><span class="title mono" dir="auto">{row.block.title}</span>{/if}
  </div>
{:else if row.t === 'hit'}
  <div class="lr line" class:current={row.line === ctx.hitLine} style:padding-inline-start={indent}>
    {#if ctx.time !== 'off'}<span class="ts mono">{clock(row.ts)}</span>{/if}
    <span class="no mono">{row.line + 1}</span>
    <span class="tx mono">{@render text(row.text)}</span>
  </div>
{:else}
  {@const b = row.body}
  {#if b.r === 'line'}
    <div class="lr line" class:current={lineNo === ctx.hitLine} style:padding-inline-start={indent} {@attach need} data-line={b.line}>
      {#if ctx.time !== 'off' && !b.n}<span class="ts mono">{clock(loaded?.ts)}</span>{/if}
      {#if b.n}<span class="no mono">{b.n}</span>{/if}
      {#if !loaded}<span class="tx mono pending">…</span>
      {:else if codeHtml}<span class="tx mono hljs">{@html codeHtml}</span>
      {:else}<span class="tx mono">{@render text(loaded.text)}</span>{/if}
    </div>
  {:else if b.r === 'text'}
    <div class="lr line" style:padding-inline-start={indent}>
      {#if b.n}<span class="no mono">{b.n}</span>{/if}
      <span class="tx mono" style:padding-inline-start="{(b.indent ?? 0) * 2}ch">{#if b.html}{@html b.html}{:else}{b.text}{/if}</span>
    </div>
  {:else if b.r === 'title'}
    <div class="lr sub tone-{b.tone ?? ''}" style:padding-inline-start={indent}>
      {#if b.tag}<Badge tone={badgeTone(b.tone)} variant="outline" label={b.tag} />{/if}
      {#if b.href}<a class="title mono lk" href={b.href} onclick={(e) => { e.preventDefault(); void openExternal(b.href!); }}>{b.text}</a>{:else}<span class="title mono" dir="auto">{b.text}</span>{/if}
      <span class="grow"></span>
      {#if b.right}<span class="summary mono tone-{b.tone ?? ''}">{b.right}</span>{/if}
    </div>
  {:else if b.r === 'cells'}
    <div class="lr cells tone-{b.tone ?? ''}" class:head={b.head} style:padding-inline-start={indent} style:grid-template-columns={b.cols}>
      {#each b.cells as c, i (i)}
        <span class="cell tone-{c.tone ?? ''}" class:mono={c.mono}>
          {#if c.bar !== undefined}<span class="bar" aria-hidden="true"><span style:inline-size="{Math.round(c.bar * 100)}%"></span></span>{/if}
          {#if c.href}<a class="lk" href={c.href} onclick={(e) => { e.preventDefault(); void openExternal(c.href!); }}>{c.text}</a>{:else}{c.text}{/if}
        </span>
      {/each}
    </div>
  {:else if b.r === 'chips'}
    <div class="lr chips" style:padding-inline-start={indent}>
      {#each b.chips as c, i (i)}<Badge variant="outline" tone={c.changed ? 'warn' : 'neutral'} title={c.changed ? 'Changed since the previous line' : undefined}><span class="k">{c.k}</span> <span class="mono">{c.v}</span></Badge>{/each}
    </div>
  {:else if b.r === 'kv'}
    <div class="lr line" style:padding-inline-start={indent}><span class="tx mono"><span class="k">{b.k}:</span> {b.v}</span></div>
  {:else if b.r === 'slot'}
    <div class="lr slot" style:padding-inline-start={indent}>
      {#if inputCard}{@render inputCard(b.data)}
      {:else}
        <Icon name="hand" size={13} />
        <span dir="auto">{String(b.data.message ?? 'Input requested')}</span>
        <span class="meta">{b.data.outcome === 'approved' ? `Approved${b.data.by ? ` by ${b.data.by}` : ''}` : b.data.outcome === 'aborted' ? `Aborted${b.data.by ? ` by ${b.data.by}` : ''}` : 'Waiting for input'}</span>
      {/if}
    </div>
  {:else if b.r === 'fold' && row.fold}
    <button type="button" class="lr fold tone-{b.tone ?? ''}" style:padding-inline-start={indent} aria-expanded={row.fold.open} onclick={(e) => ontoggle(row, e.altKey)}>
      {#if b.n}<span class="no mono">{b.n}</span>{/if}
      <Icon name={row.fold.open ? 'chevronDown' : 'chevronRight'} size={12} />
      <span class="tx mono" style:padding-inline-start="{(b.indent ?? 0) * 2}ch">{#if b.html}{@html b.label}{:else}{b.label}{/if}{#if !row.fold.open && b.summary}<span class="closed"> {b.summary}</span>{/if}</span>
    </button>
  {/if}
{/if}

<style>
  .lr {
    display: flex;
    align-items: center;
    gap: 8px;
    min-height: 20px;
    padding-inline-end: 16px;
    font-size: var(--fs-s);
    color: var(--text);
    text-align: start;
    inline-size: 100%;
    box-sizing: border-box;
    --log-indent: 18px;
  }
  button.lr,
  .hit-area {
    border: 0;
    background: none;
    cursor: pointer;
    font: inherit;
    color: inherit;
  }
  .stage {
    min-height: 28px;
    padding-block: 2px;
    border-block-start: 1px solid var(--separator);
    font-weight: 600;
  }
  .stage .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .stage:hover,
  .block:hover,
  .fold:hover {
    background: var(--hover);
  }
  .block {
    min-height: 26px;
    background: var(--surface-2);
    border-block-start: 1px solid var(--separator);
  }
  .hit-area {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    min-width: 0;
    min-height: inherit;
    padding: 0;
    text-align: start;
  }
  .block.tone-danger {
    background: var(--danger-soft);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: 1;
    min-width: 0;
  }
  .outcome {
    display: flex;
    align-items: center;
    gap: 8px;
    flex: none;
    min-width: 0;
  }
  .title {
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .grow {
    flex: 1;
  }
  .meta,
  .dur,
  .count {
    flex: none;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    white-space: nowrap;
  }
  /* The outcome is shown whole; the title gives way. Only a very long one is cut. */
  .summary {
    flex: none;
    max-inline-size: 40ch;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: var(--fs-xs);
  }
  .note {
    color: var(--text-dim);
    min-height: 24px;
  }
  .ctx {
    min-height: 26px;
    background: var(--surface-2);
    border-block-start: 1px solid var(--separator);
  }
  .line {
    align-items: flex-start;
    font-family: var(--font-mono);
    line-height: 20px;
  }
  .line.current {
    background: var(--code-find-current);
  }
  .ts,
  .no {
    flex: none;
    min-inline-size: 7ch;
    color: var(--text-dim);
    font-size: var(--fs-xs);
    text-align: end;
    user-select: none;
  }
  .no {
    min-inline-size: 4ch;
  }
  .tx {
    white-space: var(--log-ws, pre);
    overflow-wrap: anywhere;
    min-width: 0;
  }
  .pending {
    color: var(--text-dim);
  }
  .sub {
    min-height: 22px;
  }
  .cells {
    display: grid;
    gap: 0 12px;
    align-items: center;
    min-height: 20px;
  }
  .cells.head {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    font-weight: 600;
  }
  .cell {
    position: relative;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .bar {
    display: inline-block;
    inline-size: 64px;
    block-size: 5px;
    margin-inline-end: 6px;
    border-radius: var(--radius-s);
    background: var(--run-track);
    vertical-align: middle;
  }
  .bar > span {
    display: block;
    block-size: 100%;
    border-radius: var(--radius-s);
    background: var(--success);
  }
  .chips {
    flex-wrap: wrap;
    gap: 4px;
    padding-block: 2px;
  }
  .k {
    color: var(--text-dim);
  }
  .slot {
    min-height: 28px;
  }
  .fold {
    min-height: 22px;
    color: var(--text-dim);
  }
  .closed {
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
  .mark {
    background: var(--code-find);
    color: var(--code-find-text);
  }
  .lk {
    color: var(--accent-text);
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .danger,
  .tone-danger.summary,
  .cell.tone-danger,
  .sub.tone-danger .title {
    color: var(--danger);
  }
  .warning,
  .tone-warning.summary,
  .cell.tone-warning {
    color: var(--warning);
  }
  .tone-success.summary,
  .cell.tone-success {
    color: var(--success);
  }
  .tone-info.summary,
  .cell.tone-info {
    color: var(--info);
  }
  .cell.tone-dim {
    color: var(--text-dim);
  }
  .cells.tone-danger {
    background: var(--danger-soft);
  }
  /* ANSI colours (log/ansi.ts) on the semantic tokens: light and dark both read. */
  .tx :global(.fg-red) { color: var(--danger); }
  .tx :global(.fg-green) { color: var(--success); }
  .tx :global(.fg-yellow) { color: var(--warning); }
  .tx :global(.fg-blue),
  .tx :global(.fg-cyan) { color: var(--info); }
  .tx :global(.fg-magenta) { color: var(--accent-text); }
  .tx :global(.fg-black) { color: var(--text-dim); }
  .tx :global(.fg-white) { color: var(--text); }
  .tx :global(.bg-red) { background: var(--danger-soft); }
  .tx :global(.bg-green) { background: var(--success-soft); }
  .tx :global(.bg-yellow) { background: var(--warning-soft); }
  .tx :global(.bg-blue),
  .tx :global(.bg-cyan) { background: var(--info-soft); }
  .tx :global(.bg-magenta) { background: var(--accent-soft); }
  .tx :global(.b) { font-weight: 600; }
  .tx :global(.dim) { opacity: 0.75; }
  .tx :global(.i) { font-style: italic; }
  .tx :global(.u) { text-decoration: underline; }
  /* JSON tokens (blocks/json.ts). */
  .lr :global(.tok-key) { color: var(--syn-field); }
  .lr :global(.tok-str) { color: var(--syn-string); }
  .lr :global(.tok-num) { color: var(--syn-number); }
  .lr :global(.tok-kw) { color: var(--syn-keyword); }
  /* Phone (design §3 "Phone"): stage and block rows are tap targets. */
  @media (pointer: coarse), (max-width: 640px) {
    /* A finger's row (design §3: 44 px; BuildLog estimates rows at 44 on a phone). */
    .stage,
    .block,
    .fold,
    .ctx {
      min-height: 44px;
    }
    .lr {
      --log-indent: 12px;
      padding-inline-end: 10px;
    }
    .meta {
      display: none;
    }
    /* A block row is two lines: the kind and what ran, then the outcome. */
    .hit-area {
      flex-wrap: wrap;
      row-gap: 2px;
      padding-block: 4px;
    }
    .outcome {
      flex: 1 0 100%;
      padding-inline-start: 20px;
    }
    .summary {
      max-inline-size: 60%;
    }
  }
</style>
