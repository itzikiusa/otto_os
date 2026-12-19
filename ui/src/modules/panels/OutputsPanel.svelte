<script lang="ts">
  import { createRafCoalescer } from '../../lib/rafCoalesce';
  import { getDateTimeFormat } from '../../lib/intlCache';
  // Outputs — the artifacts an agent session produced (files written, PRs,
  // images, reports, URLs) folded from its transcript, with inline preview,
  // copy content and download actions.
  import { copyWithToast } from '../../lib/clipboard';
  import { tick, untrack } from 'svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { activity } from '../../lib/stores/activity.svelte';
  import { authedBlobUrl, authedText } from '../../lib/api/client';
  import { toasts } from '../../lib/toast.svelte';
  import { downloadBlob } from '../../lib/downloadBlob';
  import { downloadLink } from '../../lib/downloadLink';
  import { rel } from '../../lib/stores/now.svelte';
  import Icon, { type IconName } from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import type { Artifact } from '../../lib/api/types';

  interface Props {
    sessionId?: string | null;
    artifacts?: Artifact[] | null;
    embedded?: boolean;
  }
  let { sessionId = null, artifacts = null, embedded = false }: Props = $props();

  const focused = $derived(ws.activeSession?.kind === 'agent' ? ws.activeSession : null);
  const sid = $derived(sessionId ?? focused?.id ?? null);
  const list = $derived<Artifact[]>(artifacts ?? activity.artifacts(sid));

  const listLoading = $derived(!artifacts && sid ? activity.artifactsLoadingBySession[sid] : false);
  const listError = $derived(!artifacts && sid ? activity.artifactsErrorBySession[sid] : null);
  $effect(() => {
    const session = sid;
    if (!artifacts && session) return untrack(() => activity.watchArtifacts(session));
  });

  // ── Selection + preview ──────────────────────────────────────────────────────
  let selectedId = $state<string | null>(null);
  const selected = $derived(list.find((a) => a.id === selectedId) ?? null);

  type PreviewKind = 'html' | 'md' | 'image' | 'pdf' | 'text' | 'link' | 'download' | 'none';
  let preview = $state<{ kind: PreviewKind; url?: string; text?: string; html?: string; raw?: string; mime?: string } | null>(null);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let createdUrls: string[] = [];
  let previewRequest = 0;
  let previewIdentity = '';
  let dismissed = $state(false);

  function revokeCreated(): void {
    for (const u of createdUrls.splice(0)) URL.revokeObjectURL(u);
  }
  $effect(() => () => {
    previewRequest++;
    revokeCreated();
  });

  function ext(a: Artifact): string {
    const p = a.path ?? a.url ?? '';
    const base = p.split(/[?#]/)[0].split('/').pop() ?? '';
    const i = base.lastIndexOf('.');
    return i >= 0 ? base.slice(i + 1).toLowerCase() : '';
  }

  function classify(a: Artifact): PreviewKind {
    if (a.kind === 'pr' || a.kind === 'url') return 'link';
    const m = (a.mime ?? '').toLowerCase();
    const e = ext(a);
    if (m.startsWith('image/') || ['png', 'jpg', 'jpeg', 'gif', 'webp', 'svg'].includes(e)) return 'image';
    if (m === 'text/html' || e === 'html' || e === 'htm') return 'html';
    if (m === 'text/markdown' || e === 'md' || e === 'markdown') return 'md';
    if (m === 'application/pdf' || e === 'pdf') return 'pdf';
    if (m.startsWith('text/') || m === 'application/json' || ['csv', 'json', 'txt', 'log', 'yaml', 'yml', 'toml'].includes(e))
      return 'text';
    return 'download';
  }

  const KIND_ICON: Record<Artifact['kind'], IconName> = {
    file: 'file', pr: 'pr', image: 'image', report: 'note', url: 'link',
  };

  const TEXT_CAP = 200 * 1024;

  /** Only http(s) links are clickable — never render `javascript:` / `data:` as `<a href>`. */
  function safeHttpUrl(raw: string | null | undefined): string | undefined {
    const t = raw?.trim();
    if (!t) return undefined;
    try {
      const u = new URL(t);
      return u.protocol === 'http:' || u.protocol === 'https:' ? u.href : undefined;
    } catch {
      return undefined;
    }
  }

  async function select(a: Artifact): Promise<void> {
    const request = ++previewRequest;
    previewIdentity = JSON.stringify(a);
    selectedId = a.id;
    dismissed = false;
    preview = null;
    error = null;
    loading = false;
    revokeCreated();
    const kind = classify(a);
    if (kind === 'link') {
      preview = { kind, url: safeHttpUrl(a.url) };
      return;
    }
    if (!sid) {
      preview = { kind: 'none' };
      return;
    }
    const mine = a.id;
    const stale = (): boolean => selectedId !== mine || request !== previewRequest;
    const route = `/sessions/${encodeURIComponent(sid)}/artifacts/${encodeURIComponent(a.id)}`;
    loading = true;
    try {
      if (kind === 'image' || kind === 'pdf' || kind === 'download') {
        const url = await authedBlobUrl(route);
        if (stale()) { URL.revokeObjectURL(url); return; }
        createdUrls.push(url);
        preview = { kind, url };
      } else if (kind === 'html') {
        const html = await authedText(route);
        if (stale()) return;
        preview = { kind, html, raw: html, mime: 'text/html;charset=utf-8' };
      } else if (kind === 'md') {
        const [md, { renderNote }] = await Promise.all([
          authedText(route),
          import('../../lib/render/markdown'),
        ]);
        if (stale()) return;
        preview = { kind, html: renderNote(md, { resolve: () => null, assetUrl: () => null }), raw: md, mime: 'text/markdown;charset=utf-8' };
      } else {
        const raw = await authedText(route);
        if (stale()) return;
        const text = raw.length > TEXT_CAP ? raw.slice(0, TEXT_CAP) + `\n… (truncated at ${TEXT_CAP / 1024} KB)` : raw;
        preview = { kind: 'text', text, raw, mime: a.mime || 'text/plain;charset=utf-8' };
      }
    } catch (e) {
      if (stale()) return;
      error = loadErrorText(e);
    } finally {
      if (!stale()) loading = false;
    }
  }

  $effect(() => {
    void sid;
    previewIdentity = '';
    previewRequest++;
    loading = false;
    selectedId = null;
    dismissed = false;
    preview = null;
    error = null;
    revokeCreated();
  });

  $effect(() => {
    const first = list[0];
    if (first && !selected && !dismissed) untrack(() => void select(first));
  });

  $effect(() => {
    const current = selected;
    if (current && JSON.stringify(current) !== previewIdentity) untrack(() => void select(current));
    else if (!current) untrack(() => {
      previewRequest++;
      preview = null;
      loading = false;
      revokeCreated();
    });
  });

  let listEl = $state<HTMLUListElement | null>(null);

  function closePreview(): void {
    const prevId = selectedId;
    previewRequest++;
    dismissed = true;
    selectedId = null;
    preview = null;
    loading = false;
    revokeCreated();
    void tick().then(() => {
      const target =
        (prevId ? listEl?.querySelector<HTMLElement>(`button.arow[data-artifact-id="${CSS.escape(prevId)}"]`) : null) ??
        listEl?.querySelector<HTMLElement>('button.arow');
      target?.focus({ preventScroll: true });
    });
  }

  function onArtifactKey(e: KeyboardEvent, index: number): void {
    let next: number;
    if (e.key === 'ArrowDown') next = Math.min(index + 1, list.length - 1);
    else if (e.key === 'ArrowUp') next = Math.max(index - 1, 0);
    else if (e.key === 'Home') next = 0;
    else if (e.key === 'End') next = list.length - 1;
    else return;
    e.preventDefault();
    const row = e.currentTarget as HTMLButtonElement;
    row.closest('ul')?.querySelectorAll<HTMLButtonElement>('[role="option"]')[next]?.focus();
    void select(list[next]);
  }

  async function copyPath(a: Artifact): Promise<void> {
    await copyWithToast(a.path ?? a.url ?? '', 'path');
  }

  async function copyBody(): Promise<void> {
    if (!preview?.raw) return;
    await copyWithToast(preview.raw, 'content');
  }

  function downloadRaw(a: Artifact): void {
    if (!preview?.raw) return;
    downloadBlob(new Blob([preview.raw], { type: preview.mime ?? 'text/plain;charset=utf-8' }), downloadName(a));
  }

  const OUTPUT_FULL_FMT = getDateTimeFormat(undefined, { year: 'numeric', month: 'numeric', day: 'numeric', hour: 'numeric', minute: '2-digit', second: '2-digit' });
  function absTime(iso: string | null): string {
    if (!iso) return '';
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? '' : OUTPUT_FULL_FMT.format(d);
  }

  function scrollableIdentity(node: HTMLElement) {
    const update = () => {
      if (node.scrollHeight > node.clientHeight + 1) node.tabIndex = 0;
      else node.removeAttribute('tabindex');
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.target !== node || node.scrollHeight <= node.clientHeight) return;
      if (event.key === 'ArrowDown') node.scrollTop += 40;
      else if (event.key === 'ArrowUp') node.scrollTop -= 40;
      else if (event.key === 'PageDown') node.scrollTop += node.clientHeight;
      else if (event.key === 'PageUp') node.scrollTop -= node.clientHeight;
      else if (event.key === 'Home') node.scrollTop = 0;
      else if (event.key === 'End') node.scrollTop = node.scrollHeight;
      else return;
      event.preventDefault();
      event.stopPropagation();
    };
    node.addEventListener('keydown', onKey);
    const scheduleUpdate = createRafCoalescer(update);
    const resize = new ResizeObserver(scheduleUpdate);
    const content = new MutationObserver(scheduleUpdate);
    resize.observe(node);
    content.observe(node, { childList: true, subtree: true, characterData: true });
    update();
    return { destroy() { scheduleUpdate.cancel(); resize.disconnect(); content.disconnect(); node.removeEventListener('keydown', onKey); } };
  }

  function downloadName(a: Artifact): string {
    return (a.path ?? a.url ?? a.label).split('/').pop() || a.label;
  }
</script>

{#if !sid && !artifacts}
  <EmptyState
    icon="layers"
    title="No session selected"
    body="Open or focus an agent session to see the files, PRs and images it produced."
  />
{:else}
  <div class="outputs" class:embedded data-testid="outputs-panel">
    {#if embedded}
      <div class="list-head">
        <span class="section-title">Outputs</span>
        {#if list.length > 0}<span class="count">{list.length}</span>{/if}
      </div>
    {/if}

    <LoadState
      what="outputs"
      variant="compact"
      loading={listLoading}
      error={listError}
      empty={list.length === 0}
      onretry={() => sid && void activity.loadArtifacts(sid, true)}
    >
      {#snippet emptyView()}
        <p class="empty-line dim">
          Nothing produced yet. Files the agent writes, PRs it opens and images it captures show up here.
        </p>
      {/snippet}
      <ul class="alist" role="listbox" aria-label="Artifacts" bind:this={listEl}>
        {#each list as a, index (a.id)}
          <li class="side-row" class:selected={selectedId === a.id} role="none">
            <button
              type="button"
              class="arow side-row-main"
              data-artifact-id={a.id}
              role="option"
              aria-selected={selectedId === a.id}
              tabindex={selectedId === a.id || (!selected && index === 0) ? 0 : -1}
              onkeydown={(e) => onArtifactKey(e, index)}
              onclick={() => selectedId !== a.id && void select(a)}
              title={a.path ?? a.url ?? a.label}
            >
              <Icon name={KIND_ICON[a.kind] ?? 'file'} size={14} />
              <span class="side-row-title">{a.label}</span>
              <span class="side-row-trailing mono">
                <span>{ext(a) || a.kind}</span>
                <span title={absTime(a.produced_at)}>{a.produced_at ? rel(a.produced_at) : ''}</span>
              </span>
            </button>
          </li>
        {/each}
      </ul>
    </LoadState>

    {#if selected}
      <div class="preview" data-testid="outputs-preview">
        <div class="phead">
          <span class="ptitle" role="region" aria-label="Output name" use:scrollableIdentity title={selected.path ?? selected.url ?? ''}>{selected.label}</span>
          <span class="pactions">
            {#if preview?.raw != null}
              <button type="button" class="icon-btn pact" title="Copy content" aria-label="Copy content" onclick={() => void copyBody()}>
                <Icon name="copy" size={12} />
              </button>
              <button type="button" class="icon-btn pact" title="Download" aria-label="Download" onclick={() => downloadRaw(selected!)}>
                <Icon name="download" size={12} />
              </button>
            {/if}
            <button type="button" class="icon-btn pact" title="Copy path" aria-label="Copy path" onclick={() => void copyPath(selected!)}>
              <Icon name="link" size={12} />
            </button>
            {#if preview?.kind === 'download' || preview?.kind === 'image' || preview?.kind === 'pdf'}
              <a class="icon-btn pact" href={preview.url} download={downloadName(selected)} onclick={downloadLink} title="Download" aria-label="Download">
                <Icon name="download" size={12} />
              </a>
            {/if}
            <button type="button" class="icon-btn pact" title="Close preview" aria-label="Close preview" onclick={closePreview}>
              <Icon name="x" size={12} />
            </button>
          </span>
        </div>
        {#if selected.path ?? selected.url}
          <div class="pidentity mono" dir="ltr" role="region" aria-label="Output path" use:scrollableIdentity>{selected.path ?? selected.url}</div>
        {/if}
        {#if loading || error}
          <div class="pbody" class:err={!!error}>
            <LoadState what="the preview" variant="compact" {loading} {error} empty onretry={() => void select(selected!)} />
          </div>
        {:else if preview?.kind === 'link'}
          <div class="pbody">
            {#if preview.url}
              <a class="ext-link" href={preview.url} target="_blank" rel="noopener noreferrer">
                <Icon name="external" size={12} /> {preview.url}
              </a>
            {:else}
              <span class="dim mono">{selected.url ?? 'Unsupported link scheme'}</span>
            {/if}
          </div>
        {:else if preview?.kind === 'none'}
          <div class="pbody dim">
            <div class="mono path">{selected.path ?? selected.url}</div>
            Preview is available once this conversation is resumed in Otto.
          </div>
        {:else if preview?.kind === 'image'}
          <div class="pbody media"><img src={preview.url} alt={selected.label} /></div>
        {:else if preview?.kind === 'html'}
          <iframe class="frame" title={selected.label} sandbox="" srcdoc={preview.html}></iframe>
        {:else if preview?.kind === 'pdf'}
          <iframe class="frame" title={selected.label} sandbox="" src={preview.url}></iframe>
        {:else if preview?.kind === 'md'}
          <!-- eslint-disable-next-line svelte/no-at-html-tags — sanitized by lib/render/markdown -->
          <div class="pbody md">{@html preview.html}</div>
        {:else if preview?.kind === 'text'}
          <pre class="pbody mono text">{preview.text}</pre>
        {:else if preview?.kind === 'download'}
          <div class="pbody dim">
            No inline preview for this type.
            <a href={preview.url} download={downloadName(selected)} onclick={downloadLink}>Download {downloadName(selected)}</a>
          </div>
        {/if}
      </div>
    {/if}
  </div>
{/if}

<style>
  .outputs { display: flex; flex-direction: column; height: 100%; min-height: 0; }
  .outputs.embedded { height: auto; }
  .list-head { display: flex; align-items: center; justify-content: space-between; padding-block: 10px 6px; padding-inline: 10px; }
  .section-title { font-size: var(--fs-s); font-weight: 600; color: var(--text-dim); }
  .count { font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); background: var(--surface-2); border-radius: 999px; padding-block: 2px; padding-inline: 6px; }
  .empty-line { font-size: var(--fs-xs); line-height: 1.4; margin-block: 10px; margin-inline: 10px; }
  .dim { color: var(--text-dim); }
  .mono { font-family: var(--font-mono); }
  .alist {
    list-style: none;
    margin: 0;
    padding-block: 6px;
    padding-inline: 8px;
    display: flex;
    flex-direction: column;
    max-block-size: 40%;
    overflow-y: auto;
    flex-shrink: 0;
  }
  .outputs.embedded .alist { max-block-size: 220px; }
  .side-row-title { flex: 1; }
  .preview { flex: 1; min-block-size: 160px; display: flex; flex-direction: column; border-block-start: 1px solid var(--separator); }
  .phead {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding-block: 6px;
    padding-inline: 10px;
    border-block-end: 1px solid var(--separator);
    background: var(--surface);
    font-size: var(--fs-s);
    font-weight: 600;
  }
  .ptitle { min-inline-size: 0; max-block-size: 5em; overflow: auto; overflow-wrap: anywhere; }
  .pidentity {
    padding-block: 6px;
    padding-inline: 10px;
    max-block-size: 6em;
    overflow: auto;
    overflow-wrap: anywhere;
    flex-shrink: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    border-block-end: 1px solid var(--separator);
  }
  .pactions { display: inline-flex; gap: 2px; flex-shrink: 0; }
  .pact { inline-size: 22px; block-size: 22px; }
  @media (pointer: coarse) {
    .pact { min-inline-size: var(--hit-min); min-block-size: var(--hit-min); }
  }
  .pbody { flex: 1; min-height: 0; overflow: auto; padding: 10px; font-size: var(--fs-s); line-height: 1.5; }
  .pbody.media { display: grid; place-items: start center; background: var(--surface); }
  .pbody.media img { max-inline-size: 100%; block-size: auto; }
  .pbody.text { margin: 0; font-size: var(--fs-xs); white-space: pre-wrap; word-break: break-word; }
  .path { font-size: var(--fs-xs); word-break: break-all; margin-block-end: 6px; }
  .frame {
    flex: 1;
    min-block-size: 200px;
    inline-size: 100%;
    border: none;
    background: var(--paper);
  }
  .ext-link { display: inline-flex; align-items: center; gap: 6px; color: var(--accent-text); word-break: break-all; }
  .md :global(pre) { overflow-x: auto; }
  .md :global(img) { max-inline-size: 100%; }
</style>
