<script lang="ts">
  import { getDateTimeFormat } from '../lib/intlCache';
  import ApprovalShortcut from '../lib/components/ApprovalShortcut.svelte';
  import Skeleton from '../lib/components/Skeleton.svelte';
  import ProviderIcon from '../lib/components/ProviderIcon.svelte';
  import { rel } from '../lib/stores/now.svelte';
  import Icon from '../lib/components/Icon.svelte';
  import LoadState from '../lib/components/LoadState.svelte';
  import { notifications, type NoticeRow } from '../lib/stores/notifications.svelte';
  import { plural } from '../lib/plural';
  import type { Notice } from '../lib/api/types';

  // Keep the owning bell alive across closes. Its confirmation and rollback
  // handlers can still be awaiting a response after these rows unmount.
  let { pending, close, actionError, runMarkRead, runDismiss, openMore, copyDetail, onview }: {
    pending: number;
    close: (restoreFocus?: boolean) => void;
    actionError: { message: string; retry: () => void } | null;
    runMarkRead: (group?: string[], trigger?: HTMLButtonElement) => Promise<void>;
    runDismiss: (selection: string[], neighbor?: Element) => Promise<void>;
    openMore: (e: MouseEvent) => void;
    copyDetail: (notice: Notice) => Promise<void>;
    onview: (id: string, createdAt: string) => void;
  } = $props();

  const NB_TIME_FMT = getDateTimeFormat(undefined, {
    year: 'numeric',
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    second: '2-digit',
  });
  function fmtNoticeTime(iso: string): string {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? iso : NB_TIME_FMT.format(d);
  }

  let listEl = $state<HTMLDivElement | null>(null);
  /** Notice ids whose full detail is expanded. */
  let expanded = $state<Set<string>>(new Set());
  /** Grouped row keys whose older notices are disclosed. */
  let expandedGroups = $state<Set<string>>(new Set());
  /** Notice ids whose body is visually clamped at current panel width. */
  let clipped = $state<Set<string>>(new Set());
  /** Bodies longer than this get a clamped preview + "Show details". */
  const LONG_BODY = 140;
  /** Minimum visible dwell (ms) at >=50% intersection before a row counts as read. */
  const VIEW_DWELL_MS = 600;

  // Track which unread rows stayed meaningfully visible (>=50% intersection for
  // a brief dwell) so quick open/close or a 1px sliver never marks unseen rows read.
  $effect(() => {
    if (!listEl || typeof IntersectionObserver === 'undefined') return;
    void notifications.rows;
    void expandedGroups;
    const dwellTimers = new Map<Element, ReturnType<typeof setTimeout>>();
    const cancelDwell = (target: Element): void => {
      const timer = dwellTimers.get(target);
      if (timer !== undefined) {
        clearTimeout(timer);
        dwellTimers.delete(target);
      }
    };
    const io = new IntersectionObserver(
      (entries) => {
        for (const entry of entries) {
          if (entry.isIntersecting && entry.intersectionRatio >= 0.5) {
            if (!dwellTimers.has(entry.target)) {
              const target = entry.target as HTMLElement;
              dwellTimers.set(
                target,
                setTimeout(() => {
                  dwellTimers.delete(target);
                  const raw = target.dataset.unreadIds;
                  if (!raw) return;
                  const notice = notifications.displayed.find(n => n.id === raw);
                  if (notice) onview(raw, notice.created_at);
                  target.dataset.viewed = 'true';
                }, VIEW_DWELL_MS),
              );
            }
          } else {
            cancelDwell(entry.target);
          }
        }
      },
      { root: listEl, threshold: 0.5 },
    );
    for (const el of listEl.querySelectorAll<HTMLElement>('[data-unread-ids]')) {
      io.observe(el);
    }
    return () => {
      for (const timer of dwellTimers.values()) clearTimeout(timer);
      dwellTimers.clear();
      io.disconnect();
    };
  });

  function detectClamp(node: HTMLElement, id: string): { update(next: string): void; destroy(): void } {
    let cur = id;
    const check = (): void => {
      const isClamped = node.scrollHeight > node.clientHeight + 1 || node.scrollWidth > node.clientWidth + 1;
      if (isClamped === clipped.has(cur)) return;
      clipped = toggled(clipped, cur);
    };
    const raf = requestAnimationFrame(check);
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(check) : null;
    ro?.observe(node);
    return { update(nextId: string) { cur = nextId; check(); }, destroy() { cancelAnimationFrame(raf); ro?.disconnect(); } };
  }

  function dismissNeighbor(trigger: HTMLElement) {
    const row = trigger.closest('.nb-sub-item, .nb-item');
    if (!row || !listEl) return;
    const rows = Array.from(listEl.querySelectorAll(row.matches('.nb-item') ? '.nb-item' : '.nb-sub-item'));
    const i = rows.indexOf(row);
    return rows[i + 1] ?? rows[i - 1];
  }

  function actionLabel(notice: Notice): string | null {
    switch (notice.action?.type) {
      case 'open_url':
        return 'Open link';
      case 'open_session':
        return 'Go to session';
      case 'reauth':
        return 'Re-authenticate';
      case 'open_route':
        return notice.title.includes('waiting for your approval') ? 'Review' : (notice.source_key ?? '').startsWith('session:') && notice.action.route.startsWith('threads/') ? 'Open thread' : 'Open';
      default:
        return null;
    }
  }

  function isLong(n: Notice): boolean {
    return n.body.length > LONG_BODY || n.body.includes('\n');
  }

  function toggled(current: Set<string>, id: string): Set<string> {
    const next = new Set(current);
    if (!next.delete(id)) next.add(id);
    return next;
  }

  function activateNotice(notice: Notice): void {
    void notifications.markRead(notice.id);
    if (notice.action) {
      close(false);
      void notifications.runAction(notice);
    }
  }

  function activate(row: NoticeRow): void {
    const n = row.latest;
    if (!n.action && (isLong(n) || clipped.has(n.id))) expanded = toggled(expanded, n.id);
    activateNotice(n);
  }

  const SECTION: Record<NoticeRow['bucket'], string> = { 0: 'Needs you', 1: 'Alerts', 2: 'Recent' };
  const sections = $derived.by(() => {
    const out: { bucket: NoticeRow['bucket']; rows: NoticeRow[] }[] = [];
    for (const r of notifications.rows) {
      const last = out[out.length - 1];
      if (last && last.bucket === r.bucket) last.rows.push(r);
      else out.push({ bucket: r.bucket, rows: [r] });
    }
    return out;
  });

  const allRead = $derived(notifications.displayed.every((n) => n.read));
</script>

<header class="panel-head">
  <span class="panel-title">Notifications</span>
  <span class="grow"></span>
  <button
    class="btn ghost small"
    onclick={() => void runMarkRead()}
    disabled={allRead}
  >
    Mark all read
  </button>
  <button
    class="btn ghost small nb-more-btn"
    onclick={openMore}
    aria-label="More notification actions"
    title="More notification actions"
  >
    <Icon name="more" size={13} />
  </button>
</header>

{#if actionError}
  <div class="nb-action-err">
    <LoadState
      what="notification update"
      variant="compact"
      errorTitle="Action didn’t complete"
      error={actionError.message}
      empty
      onretry={() => actionError?.retry()}
    />
  </div>
{/if}

<div class="panel-list" bind:this={listEl}>
  {#if pending}<div class="nb-section"><ApprovalShortcut close={() => close(false)} /></div>{/if}
  {#if notifications.error && notifications.notices.length === 0}
    <LoadState
      what="notifications"
      variant="compact"
      error={notifications.error}
      empty
      onretry={() => void notifications.load()}
    />
  {:else if !notifications.settled}
    <div class="panel-empty">
      <span class="spinner" style="--spinner-size: 18px" aria-hidden="true"></span>
      <Skeleton rows={3} height={36} label="notifications" />
    </div>
  {:else if notifications.rows.length === 0}
    {#if !pending}
      <div class="panel-empty"><Icon name="bell" size={24} /><p>You’re all caught up</p></div>
    {/if}
  {:else}
    <!-- A refresh failed but rows are here (kept, or ingested live
         from /ws/events): LoadState shows them under its slim
         "Couldn’t refresh" bar + Retry (S12-305). -->
    <LoadState
      what="notifications"
      error={notifications.error}
      loading={notifications.loading}
      onretry={() => notifications.load()}
    >
    {#each sections as sec (sec.bucket)}
      {#if sections.length > 1}
        <div class="nb-section">{SECTION[sec.bucket]}</div>
      {/if}
      {#each sec.rows as row (row.key)}
        {@const n = row.latest}
        {@const long = (isLong(n) || clipped.has(n.id))}
        {@const act = actionLabel(n)}
        {@const unreadGroupIds = row.notices.filter((x) => !x.read).map((x) => x.id)}
        <div
          class="nb-item"
          class:unread={row.unread}
          data-unread-ids={!n.read ? n.id : undefined}
        >
          <button
            class="nb-row"
            onclick={() => activate(row)}
            title={act ?? (long ? (expanded.has(n.id) ? 'Hide details' : 'Show details') : undefined)}
          >
            <span class="nb-dot" aria-hidden="true"></span>
            <span class="nb-lead" aria-hidden="true">
              {#if row.provider}
                <ProviderIcon provider={row.provider} size={16} />
              {:else if row.severity === 'error'}
                <span class="nb-sev err"><Icon name="warning" size={14} /></span>
              {:else if row.severity === 'warn'}
                <span class="nb-sev warn"><Icon name="warning" size={14} /></span>
              {:else if row.sessionId}
                <Icon name="command" size={14} />
              {:else}
                <Icon name={n.kind === 'credential' ? 'key' : 'bell'} size={14} />
              {/if}
            </span>
            <span class="nb-main">
              <span class="nb-line">
                {#if row.severity !== 'info'}
                  <strong class="nb-level">{row.severity === 'error' ? 'Error' : 'Warning'}</strong>
                {/if}
                <bdi class="nb-title">{row.title}</bdi>
                {#if row.provider && row.severity !== 'info'}
                  <span class="nb-sev {row.severity === 'error' ? 'err' : 'warn'}">
                    <Icon name="warning" size={12} />
                  </span>
                {/if}
                {#if row.notices.length > 1}
                  <span class="nb-count">×{row.notices.length}</span>
                  <span class="sr-only">notifications</span>
                {/if}
                <time class="nb-time" datetime={n.created_at} title={fmtNoticeTime(n.created_at)}>{rel(n.created_at, { compact: true })}</time>
              </span>
              {#if row.text}
                <span dir="auto" class="nb-text" class:one={row.sessionId !== null} title={row.sessionId ? row.text : undefined} use:detectClamp={n.id}>
                  {row.text}
                </span>
              {/if}
            </span>
            {#if row.unread}<span class="sr-only">Unread</span>{/if}
            {#if act}<span class="sr-only">{act}</span>{/if}
          </button>
          {#if row.notices.length > 1}
            {@const older = row.notices.slice(1)}
            {@const groupOpen = expandedGroups.has(row.key)}
            <div class="nb-group-controls">
              <button
                type="button"
                class="nb-disclose nb-group-toggle"
                aria-expanded={groupOpen}
                onclick={() => { expandedGroups = toggled(expandedGroups, row.key); }}
              >
                <Icon name={groupOpen ? 'chevronUp' : 'chevronDown'} size={12} />
                {groupOpen ? 'Hide earlier notices' : `Show ${plural(older.length, 'earlier notice')}`}
              </button>
              {#if unreadGroupIds.length > 0}
                <button type="button" class="nb-disclose nb-group-read" onclick={e => void runMarkRead(unreadGroupIds, e.currentTarget)}>
                  Mark group read
                </button>
              {/if}
            </div>
            {#if groupOpen}
              <div class="nb-group-list" role="region" aria-label={`Earlier notices for ${row.title}`}>
                {#each older as item (item.id)}
                  {@const itemAct = actionLabel(item)}
                  <div class="nb-sub-item" class:unread={!item.read} data-unread-ids={!item.read ? item.id : undefined}>
                    <span class="nb-sub-dot" aria-hidden="true"></span>
                    <div class="nb-sub-main">
                      <div class="nb-sub-head">
                        <span class="nb-sub-title">{item.title}</span>
                        <time class="nb-time" datetime={item.created_at} title={fmtNoticeTime(item.created_at)}>{rel(item.created_at, { compact: true })}</time>
                      </div>
                      {#if item.body && item.body !== item.title}
                        <div dir="auto" class="nb-sub-body">{item.body}</div>
                      {/if}
                      {#if itemAct}
                        <div class="nb-sub-actions">
                          <button type="button" class="btn ghost small nb-sub-act" onclick={() => activateNotice(item)}>
                            {itemAct}
                          </button>
                        </div>
                      {/if}
                    </div>
                    <button
                      type="button"
                      class="nb-sub-dismiss"
                      onclick={(e) => void runDismiss([item.id], dismissNeighbor(e.currentTarget))}
                      aria-label={`Dismiss ${item.title}`}
                      title={`Dismiss ${item.title}`}
                    >
                      <Icon name="x" size={12} />
                    </button>
                  </div>
                {/each}
              </div>
            {/if}
          {/if}
          {#if long}
            <button
              type="button"
              class="nb-disclose"
              aria-expanded={expanded.has(n.id)}
              onclick={() => { expanded = toggled(expanded, n.id); }}
            >
              <Icon name={expanded.has(n.id) ? 'chevronUp' : 'chevronDown'} size={12} />
              {expanded.has(n.id) ? 'Hide details' : 'Show details'}
            </button>
            {#if expanded.has(n.id)}
              <div class="nb-detail">
                <pre dir="auto">{n.body}</pre>
                <button type="button" class="btn ghost small nb-copy" onclick={() => copyDetail(n)}>
                  <Icon name="copy" size={12} /> Copy
                </button>
              </div>
            {/if}
          {/if}
          <button
            type="button"
            class="nb-dismiss"
            onclick={(e) => void runDismiss(row.notices.map(x => x.id), dismissNeighbor(e.currentTarget))}
            aria-label={row.notices.length > 1 ? `Dismiss all ${row.notices.length} notifications for ${row.title}` : `Dismiss ${row.title}`}
            title={row.notices.length > 1 ? `Dismiss all ${row.notices.length} notifications for ${row.title}` : `Dismiss ${row.title}`}
          >
            <Icon name="x" size={12} />
          </button>
        </div>
      {/each}
    {/each}
    </LoadState>
  {/if}
</div>

<style>
  .panel-head { display: flex; align-items: center; gap: 2px; padding-block: 8px; padding-inline: 14px 8px; border-bottom: 1px solid var(--border); flex-shrink: 0; }
  .nb-action-err { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 6px 12px; font-size: var(--fs-xs); color: var(--danger); background: var(--danger-soft); border-block-end: 1px solid var(--border); flex-shrink: 0; }
  .nb-group-controls { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; margin: -4px 0 6px; margin-inline-start: 40px; }
  .nb-group-controls .nb-disclose { margin: 0; }
  .nb-item:has(.nb-group-controls) .nb-row { padding-block: 6px; min-height: 44px; }
  .panel-title { font-size: var(--fs-m); font-weight: 600; color: var(--text); }
  .nb-more-btn { padding: 0 6px; }
  .panel-list { overflow-y: auto; flex: 1; min-height: 0; padding-block: 4px; }
  .panel-empty { display: flex; flex-direction: column; align-items: center; gap: 8px; padding: 36px 24px; color: var(--text-dim); }
  .panel-empty p { margin: 0; font-size: var(--fs-m); }
  .nb-section { padding: 8px 14px 2px; font-size: var(--fs-xs); font-weight: 600; color: var(--text-dim); }
  .nb-item { position: relative; margin: 0 4px; border-radius: var(--radius-m); }
  .nb-row { display: flex; align-items: flex-start; gap: 8px; width: 100%; min-height: 48px; padding-block: 8px; padding-inline: 4px 28px; border: none; border-radius: inherit; background: transparent; color: var(--text); text-align: start; font: inherit; cursor: pointer; }
  .nb-row:hover { background: var(--hover); }
  .nb-row:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .nb-dot { width: 7px; height: 7px; margin-top: 6px; border-radius: 50%; flex-shrink: 0; background: transparent; }
  .nb-item.unread .nb-dot { background: var(--accent); }
  .nb-lead { display: grid; place-items: center; width: 18px; height: 18px; flex-shrink: 0; color: var(--text-dim); }
  .nb-sev { display: inline-grid; place-items: center; flex-shrink: 0; }
  .nb-sev.warn { color: var(--warning); }
  .nb-sev.err { color: var(--danger); }
  .nb-main { display: flex; flex-direction: column; gap: 1px; flex: 1; min-width: 0; }
  .nb-line { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .nb-level { font-size: var(--fs-s); }
  .nb-title { flex: 0 1 auto; min-width: 0; font-size: var(--fs-m); color: var(--text-dim); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .nb-item.unread .nb-title { color: var(--text); font-weight: 600; }
  .nb-count { flex-shrink: 0; padding: 0 4px; border-radius: var(--radius-s); background: var(--surface-2); color: var(--text-dim); font-size: var(--fs-xs); line-height: 16px; }
  .nb-time { margin-inline-start: auto; flex-shrink: 0; padding-inline-start: 6px; font-size: var(--fs-xs); color: var(--text-dim); }
  .nb-text { font-size: var(--fs-s); color: var(--text-dim); line-height: 1.4; word-break: break-word; display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; overflow: hidden; }
  .nb-text.one { -webkit-line-clamp: 1; line-clamp: 1; }
  .nb-disclose { display: inline-flex; align-items: center; gap: 4px; margin: -4px 0 6px; margin-inline-start: 40px; padding: 2px 4px; border: none; border-radius: var(--radius-s); background: transparent; color: var(--accent-text); font-size: var(--fs-xs); cursor: pointer; }
  .nb-disclose:hover { background: var(--hover); }
  .nb-disclose:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -1px; }
  .nb-group-list { display: flex; flex-direction: column; gap: 4px; margin: 0 8px 8px; margin-inline-start: 40px; padding: 6px 8px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); }
  .nb-sub-item { display: flex; align-items: flex-start; gap: 6px; padding: 4px 2px; border-block-start: 1px solid var(--separator); }
  .nb-sub-item:first-child { border-block-start: none; padding-block-start: 0; }
  .nb-sub-dot { width: 6px; height: 6px; margin-block-start: 6px; border-radius: 50%; flex-shrink: 0; background: transparent; }
  .nb-sub-item.unread .nb-sub-dot { background: var(--accent); }
  .nb-sub-main { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 2px; }
  .nb-sub-head { display: flex; align-items: center; gap: 6px; min-width: 0; }
  .nb-sub-title { font-size: var(--fs-xs); font-weight: 500; color: var(--text); overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .nb-sub-body { font-size: var(--fs-xs); color: var(--text-dim); line-height: 1.35; word-break: break-word; }
  .nb-sub-actions { margin-block-start: 2px; }
  .nb-sub-act { padding: 1px 6px; font-size: var(--fs-xs); color: var(--accent-text); }
  .nb-sub-dismiss { display: grid; place-items: center; width: 20px; height: 20px; flex-shrink: 0; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; }
  .nb-sub-dismiss:hover { background: var(--hover); color: var(--text); }
  .nb-sub-dismiss:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -1px; }
  .nb-detail { position: relative; margin: 0 8px 8px; margin-inline-start: 40px; }
  .nb-detail pre { margin: 0; max-height: 160px; overflow: auto; padding: 8px 10px; padding-inline-end: 64px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface-2); color: var(--text); font-family: var(--font-mono); font-size: var(--fs-xs); line-height: 1.45; white-space: pre-wrap; word-break: break-word; }
  .nb-copy { position: absolute; top: 4px; inset-inline-end: 4px; }
  .nb-dismiss { position: absolute; top: 8px; inset-inline-end: 6px; display: grid; place-items: center; width: 20px; height: 20px; border: none; border-radius: var(--radius-s); background: transparent; color: var(--text-dim); cursor: pointer; opacity: 0; }
  @media (prefers-reduced-motion: no-preference) {
    .nb-dismiss { transition: opacity var(--dur-fast) ease-out, background var(--dur-fast) ease-out; }
  }
  .nb-item:hover .nb-dismiss, .nb-item:focus-within .nb-dismiss { opacity: 1; }
  .nb-dismiss:hover { background: var(--hover); color: var(--text); }
  .nb-dismiss:focus-visible { opacity: 1; outline: 2px solid var(--accent-text); outline-offset: -1px; }
</style>
