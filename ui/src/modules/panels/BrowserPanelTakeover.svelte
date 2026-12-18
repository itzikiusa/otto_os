<script lang="ts">
  import { isImeComposing } from '../../lib/safeNum';
  import { tick } from 'svelte';
  import { focusOnMount } from '../../lib/focusOnMount';
  import { ws } from '../../lib/stores/workspace.svelte';
  import { api, baseUrl } from '../../lib/api/client';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { plural } from '../../lib/plural';
  import Icon from '../../lib/components/Icon.svelte';
  import type { BrowserProxyTicket } from '../../lib/api/types';

  export type Annotation = {
    id: string;
    tabId: string;
    url: string;
    desc: string;
    comment: string;
  };

  interface Props {
    active: boolean;
    activeId: string;
    current: string;
    takeover: boolean;
    reloadTick: number;
    annotations: Annotation[];
    browserEl: HTMLDivElement | null;
    takeoverBtnEl: HTMLButtonElement | null;
    onrelease: () => void;
    onannotations: (next: Annotation[]) => void;
  }

  let {
    active,
    activeId,
    current,
    takeover,
    reloadTick,
    annotations,
    browserEl,
    takeoverBtnEl,
    onrelease,
    onannotations,
  }: Props = $props();

  const session = $derived(ws.activeSession);
  const sendTarget = $derived(session?.kind === 'agent' ? session : null);

  let annotSeq = 0;
  let previewOpen = $state(false);
  let includeOtherTabs = $state(false);
  let sending = $state(false);

  const currentMarks = $derived(
    current ? annotations.filter((a) => a.tabId === activeId && a.url === current) : [],
  );
  const otherMarks = $derived(
    current ? annotations.filter((a) => a.tabId !== activeId || a.url !== current) : annotations,
  );
  const marksToSend = $derived(includeOtherTabs ? annotations : currentMarks);

  function groupMarksByUrl(marks: Annotation[]): { url: string; items: Annotation[] }[] {
    const groups = new Map<string, Annotation[]>();
    for (const m of marks) {
      const key = m.url || '(unknown URL)';
      const bucket = groups.get(key);
      if (bucket) bucket.push(m);
      else groups.set(key, [m]);
    }
    return [...groups.entries()].map(([url, items]) => ({ url, items }));
  }

  const groupedSendMarks = $derived(groupMarksByUrl(marksToSend));

  type Popover = { open: boolean; x: number; y: number; desc: string; tabId: string; url: string };
  let popover = $state<Popover>({ open: false, x: 0, y: 0, desc: '', tabId: '', url: '' });
  let popoverComment = $state('');
  let popEl = $state<HTMLDivElement | null>(null);
  let frame = $state<HTMLIFrameElement | null>(null);

  // Reset popover / preview when switching tabs, changing URL, or leaving takeover.
  $effect(() => {
    void activeId;
    void current;
    previewOpen = false;
    includeOtherTabs = false;
    popover = { open: false, x: 0, y: 0, desc: '', tabId: '', url: '' };
  });

  $effect(() => {
    if (!takeover) {
      popover = { open: false, x: 0, y: 0, desc: '', tabId: '', url: '' };
    }
  });

  // Mint single-use proxy ticket bound to URL when take-over is active.
  let proxySrc = $state('');
  let proxySeq = 0;
  $effect(() => {
    const url = current;
    const on = takeover;
    void reloadTick;
    const seq = ++proxySeq;
    proxySrc = '';
    if (!on || !url) return;
    api
      .post<BrowserProxyTicket>('/browser/proxy-ticket', { url })
      .then((r) => {
        if (seq !== proxySeq) return;
        proxySrc = `${baseUrl()}/browser/proxy?url=${encodeURIComponent(url)}&ticket=${encodeURIComponent(r.ticket)}`;
      })
      .catch((e) => {
        if (seq !== proxySeq) return;
        toastError('Couldn’t take over this page', e);
        onrelease();
      });
  });

  function syncTakeoverMessage(): void {
    frame?.contentWindow?.postMessage({ type: 'otto-takeover', enabled: takeover }, '*');
  }

  function onFrameLoad(): void {
    syncTakeoverMessage();
  }

  $effect(() => {
    const _t = takeover;
    syncTakeoverMessage();
  });

  // postMessage listener for picker events from the proxy iframe.
  $effect(() => {
    if (!takeover) return;
    function onMessage(ev: MessageEvent): void {
      if (!ev.data || typeof ev.data !== 'object') return;
      if (ev.data.type === 'otto-element' && takeover) {
        if (!frame || ev.source !== frame.contentWindow) return;
        if (popover.open && popoverComment.trim()) return;
        const raw = ev.data as { desc?: unknown; x?: unknown; y?: unknown };
        const desc = String(raw.desc ?? '').slice(0, 2000);
        const rawX = Number(raw.x);
        const rawY = Number(raw.y);
        const x = Number.isFinite(rawX) ? rawX : 0;
        const y = Number.isFinite(rawY) ? rawY : 0;
        const url = current;
        const left = frame.offsetLeft;
        const top = frame.offsetTop;
        const maxX = left + Math.max(0, frame.clientWidth - 320);
        const maxY = top + Math.max(0, frame.clientHeight - 200);
        popoverComment = '';
        popover = {
          open: true,
          x: Math.min(Math.max(left, left + x), maxX),
          y: Math.min(Math.max(top, top + y), maxY),
          desc,
          tabId: activeId,
          url,
        };
      }
    }
    window.addEventListener('message', onMessage);
    return () => window.removeEventListener('message', onMessage);
  });

  // Clamp the popover into the panel using its real size.
  $effect(() => {
    if (!popover.open || !popEl || !browserEl) return;
    const pad = 8;
    const maxX = Math.max(pad, browserEl.clientWidth - popEl.offsetWidth - pad);
    const maxY = Math.max(pad, browserEl.clientHeight - popEl.offsetHeight - pad);
    const x = Math.min(Math.max(pad, popover.x), maxX);
    const y = Math.min(Math.max(pad, popover.y), maxY);
    if (x !== popover.x || y !== popover.y) popover = { ...popover, x, y };
  });

  function closePopover(): void {
    popover = { ...popover, open: false };
    void tick().then(() => takeoverBtnEl?.focus());
  }

  // Esc handler scoped to this panel.
  $effect(() => {
    function onKeydown(e: KeyboardEvent): void {
      if (!active || e.defaultPrevented || !browserEl?.contains(document.activeElement)) return;
      if (e.key === 'Escape') {
        if (popover.open) closePopover();
        else if (takeover) onrelease();
      }
    }
    window.addEventListener('keydown', onKeydown);
    return () => window.removeEventListener('keydown', onKeydown);
  });

  function addAnnotation(): void {
    if (!popover.open) return;
    const comment = popoverComment.trim();
    if (!comment) return;
    onannotations([
      ...annotations,
      {
        id: `a${++annotSeq}`,
        tabId: popover.tabId || activeId,
        url: popover.url || current,
        desc: popover.desc,
        comment,
      },
    ]);
    popoverComment = '';
    closePopover();
  }

  function removeAnnotation(id: string): void {
    const next = annotations.filter((a) => a.id !== id);
    onannotations(next);
    const remaining = includeOtherTabs
      ? next
      : next.filter((a) => a.tabId === activeId && a.url === current);
    if (remaining.length === 0) previewOpen = false;
  }

  function clearVisibleMarks(): void {
    const drop = new Set(marksToSend.map((m) => m.id));
    onannotations(annotations.filter((a) => !drop.has(a.id)));
    previewOpen = false;
  }

  function popoverKeydown(e: KeyboardEvent): void {
    if (isImeComposing(e)) return;
    if (e.key === 'Escape') {
      e.preventDefault();
      e.stopPropagation();
      closePopover();
    } else if (e.key === 'Enter' && (e.ctrlKey || e.metaKey)) {
      addAnnotation();
    }
  }

  async function sendToAgent(): Promise<void> {
    if (sending) return;
    if (!ws.activeSessionId || ws.activeSession?.kind !== 'agent') {
      toasts.error('Can’t send yet', 'Open an agent session to receive the feedback.');
      return;
    }
    const batch = typeof marksToSend !== 'undefined' ? marksToSend : annotations;
    const n = batch.length;
    if (n === 0) return;
    const byUrl = new Map<string, Annotation[]>();
    for (const m of batch) {
      const key = m.url || current || '(unknown URL)';
      const bucket = byUrl.get(key);
      if (bucket) bucket.push(m);
      else byUrl.set(key, [m]);
    }
    const groups = [...byUrl.entries()].map(([url, items]) => ({ url, items }));
    const text =
      groups.length === 1
        ? `User left ${n} comment(s) while reviewing ${groups[0].url}:\n\n${groups[0].items.map((a, i) => `${i + 1}. ${a.desc} — ${a.comment}`).join('\n')}\n\nPlease inspect each and propose fixes.`
        : `User left ${n} comment(s) across ${groups.length} pages:\n\n${groups
            .map((g) => `Page: ${g.url}\n${g.items.map((a, i) => `${i + 1}. ${a.desc} — ${a.comment}`).join('\n')}`)
            .join('\n\n')}\n\nPlease inspect each and propose fixes.`;
    const sent = new Set(batch);
    const targetSession = ws.activeSessionId;
    if (!targetSession) return;
    sending = true;
    try {
      await api.post(`/sessions/${encodeURIComponent(targetSession)}/input`, { text, submit: true });
      const remaining = annotations.filter((a) => !sent.has(a));
      if (typeof onannotations === 'function') onannotations(remaining);
      else annotations = remaining;
      if (typeof previewOpen !== 'undefined') previewOpen = false;
      if (typeof includeOtherTabs !== 'undefined') includeOtherTabs = false;
      toasts.success('Sent to agent', plural(n, 'comment'));
    } catch (e) {
      toastError('Couldn’t send the comments to the agent', e);
    } finally {
      sending = false;
    }
  }
</script>

{#if takeover && current}
  {#key proxySrc}
    <iframe
      bind:this={frame}
      class="frame takeover-cursor"
      src={proxySrc}
      title="Browser"
      referrerpolicy="no-referrer"
      sandbox="allow-scripts"
      onload={onFrameLoad}
    ></iframe>
  {/key}
{/if}

{#if popover.open}
  <div
    class="popover"
    bind:this={popEl}
    style="left:{popover.x}px; top:{popover.y}px;"
    role="dialog"
    aria-modal="true"
    aria-label="Add comment"
    tabindex="-1"
    onkeydown={popoverKeydown}
  >
    <div class="popover-desc" title={popover.desc}>{popover.desc}</div>
    <textarea
      dir="auto"
      aria-label="Comment"
      class="input popover-textarea"
      bind:value={popoverComment}
      placeholder="Your comment…"
      rows={3}
      onkeydown={popoverKeydown}
      use:focusOnMount
    ></textarea>
    <div class="popover-actions">
      <button class="btn" onclick={closePopover}>Cancel</button>
      <button class="btn primary" disabled={!popoverComment.trim()} onclick={addAnnotation}>
        Add comment
      </button>
    </div>
  </div>
{/if}

{#if currentMarks.length > 0 || (previewOpen && marksToSend.length > 0)}
  {#if previewOpen && marksToSend.length > 0}
    <div class="annot-preview" role="region" aria-label="Send preview">
      <div class="annot-preview-head">
        <span class="annot-preview-target">
          Target: <strong>{sendTarget ? (sendTarget.title || 'Active agent') : 'No active agent'}</strong>
        </span>
        {#if otherMarks.length > 0}
          <label class="annot-scope-toggle">
            <input type="checkbox" bind:checked={includeOtherTabs} />
            Include {plural(otherMarks.length, 'mark')} from other pages
          </label>
        {/if}
      </div>
      <div class="annot-preview-groups">
        {#each groupedSendMarks as grp (grp.url)}
          <div class="annot-url-group">
            <div class="annot-url-head" title={grp.url}>{grp.url}</div>
            {#each grp.items as item (item.id)}
              <div class="annot-item-row">
                <div class="annot-item-text">
                  <span class="annot-item-desc" title={item.desc}>{item.desc}</span>
                  <span class="annot-item-comment">{item.comment}</span>
                </div>
                <button
                  type="button"
                  class="icon-btn annot-item-del"
                  aria-label="Remove mark"
                  title="Remove mark"
                  onclick={() => removeAnnotation(item.id)}
                >
                  <Icon name="x" size={12} />
                </button>
              </div>
            {/each}
          </div>
        {/each}
      </div>
    </div>
  {/if}
  <div class="annot-badge">
    <button
      type="button"
      class="btn ghost small annot-preview-btn"
      aria-expanded={previewOpen}
      onclick={() => (previewOpen = !previewOpen)}
      title="Preview target agent and grouped page URLs before sending"
    >
      <Icon name={previewOpen ? 'chevronDown' : 'chevronUp'} size={12} />
      {marksToSend.length} marked
    </button>
    <button
      type="button"
      class="btn primary small send-target"
      onclick={sendToAgent}
      disabled={!sendTarget || sending || marksToSend.length === 0}
      title={sendTarget
        ? `Send ${plural(marksToSend.length, 'mark')} (${plural(groupedSendMarks.length, 'page')}) to ${sendTarget.title || 'the active agent'}`
        : 'Open an agent session to send marks'}
    >
      {sending ? 'Sending…' : `Send ${marksToSend.length} to ${sendTarget?.title || 'agent'}`}
    </button>
    <button
      type="button"
      class="btn small"
      title={includeOtherTabs ? 'Clear all marks' : 'Clear marks on this page'}
      onclick={clearVisibleMarks}
    >
      Clear
    </button>
  </div>
{/if}

<style>
  .frame { flex: 1; min-height: 0; width: 100%; border: none;
    background: #fff; /* ui-guards: allow — a web page’s default canvas, not app chrome */
  }
  .frame.takeover-cursor { cursor: crosshair; }
  .popover { position: absolute; z-index: var(--z-sticky); width: 300px; max-width: calc(100% - 16px); max-height: calc(100% - 16px); overflow-y: auto; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s); box-shadow: var(--glass-shadow); padding: 10px; display: flex; flex-direction: column; gap: 8px; }
  .popover-desc { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--accent-text); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; background: var(--accent-soft); padding: 4px 6px; border-radius: var(--radius-s); border: 1px solid var(--accent-line); }
  .popover-textarea { width: 100%; resize: vertical; font-size: var(--fs-s); min-height: 64px; box-sizing: border-box; }
  .popover-actions { display: flex; justify-content: flex-end; gap: 6px; }
  .send-target { max-inline-size: 28ch; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .annot-badge { position: absolute; bottom: 34px; inset-inline-end: 10px; z-index: var(--z-sticky); display: flex; align-items: center; gap: 6px; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s); padding: 4px 8px; box-shadow: var(--glass-shadow); }
  .annot-preview { position: absolute; bottom: 72px; inset-inline-end: 10px; z-index: var(--z-sticky); width: min(360px, calc(100% - 20px)); max-height: min(260px, calc(100% - 140px)); display: flex; flex-direction: column; gap: 6px; padding: 8px 10px; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-m); box-shadow: var(--glass-shadow); overflow: hidden; }
  .annot-preview-head { display: flex; flex-direction: column; gap: 4px; font-size: var(--fs-xs); color: var(--text-dim); border-block-end: 1px solid var(--separator); padding-block-end: 6px; }
  .annot-preview-target strong { color: var(--text); }
  .annot-scope-toggle { display: inline-flex; align-items: center; gap: 6px; color: var(--text-dim); cursor: pointer; }
  .annot-preview-groups { display: flex; flex-direction: column; gap: 8px; overflow-y: auto; min-height: 0; }
  .annot-url-group { display: flex; flex-direction: column; gap: 4px; }
  .annot-url-head { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--accent-text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .annot-item-row { display: flex; align-items: flex-start; gap: 6px; padding: 4px 6px; border-radius: var(--radius-s); background: var(--surface-2); }
  .annot-item-text { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .annot-item-desc { font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .annot-item-comment { font-size: var(--fs-xs); color: var(--text); word-break: break-word; }
  .annot-item-del { flex-shrink: 0; width: 18px; height: 18px; }
  .annot-preview-btn { display: inline-flex; align-items: center; gap: 4px; font-size: var(--fs-xs); color: var(--text-dim); }
</style>
