<script lang="ts">
  import InboxRow from '../../../lib/components/InboxRow.svelte';
  import Icon, { asIcon } from '../../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { openExternal } from '../../../lib/external';
  import { inboxFold, originIds, originLink, runContext, runLine3, runTitle, runWord, ago, type InboxRun } from './runWords';

  interface Props {
    run: InboxRun;
    unread: boolean;
    now: number;
    focused?: boolean;
    selected?: boolean;
    onopen: (run: InboxRun) => void;
    ondetail: (run: InboxRun) => void;
    menu?: (run: InboxRun) => MenuItem[];
  }
  let { run, unread, now, focused = false, selected = false, onopen, ondetail, menu }: Props = $props();

  const w = $derived(run.overview ? runWord(run.overview, { startedAt: run.startedAt, now }) : runWord({ state: run.state, attention: [] }, { startedAt: run.startedAt, now, raw: run.status }));
  const word = $derived(run.state === 'succeeded' && !unread ? null : w.word);
  const time = $derived(run.finishedAt ? ago(now - Date.parse(run.finishedAt)) : '');
  const link = $derived(originLink(run.origin));
  const menuItems = $derived(menu?.(run) ?? []);
  const primaryAction = $derived(
    menuItems.find((m) => !m.separator && typeof m.label === 'string' && (inboxFold(run.state) === 'recent' ? /^Run again/ : /^Stop run/).test(m.label)),
  );
  const isRunning = $derived(run.state === 'running' || run.state === 'waiting');
  const progressPct = $derived.by(() => {
    const ov = run.overview;
    if (!isRunning || !ov || !ov.steps_total) return null;
    return Math.max(4, Math.min(100, Math.round((ov.steps_done / ov.steps_total) * 100)));
  });

  function openMenu(e: MouseEvent): void {
    e.preventDefault();
    ctxMenu.show(e, [
      { label: 'Open', icon: 'external', action: () => ondetail(run) },
      ...(link ? [{ label: link.label, icon: 'external' as const, action: () => void openExternal(link.url) }] : []),
      ...menuItems,
    ]);
  }
</script>

<div class="run-row" class:kbd-focus={focused} data-testid="wf-run-row" data-run-id={run.id} data-state={run.state}>
  <InboxRow
    title={runTitle(run)}
    {word}
    tone={word ? w.tone : ''}
    {time}
    {selected} onPage
    strong={inboxFold(run.state) === 'needs' || unread}
    tip={run.overview?.headline}
    onclick={() => onopen(run)}
    oncontextmenu={openMenu}
  >
    {#snippet context()}<span class="ctx ellipsis" dir="auto" title={originIds(run.origin) || undefined} data-testid="wf-run-row-context">{runContext(run)}</span>{/snippet}
    {#snippet line3()}
      <span class="l3-wrap">
        <span class="ellipsis" dir="auto">{runLine3(run, now, !!word)}</span>
        {#if progressPct !== null}
          <span class="run-bar" title={`${run.overview?.steps_done ?? 0} of ${run.overview?.steps_total ?? 0} steps done`}>
            <span class="run-bar-fill" style:inline-size={`${progressPct}%`}></span>
          </span>
        {/if}
      </span>
    {/snippet}
    {#snippet actions()}
      {#if link}
        <button
          type="button"
          class="icon-btn reveal-on-hover extra-action"
          aria-label={link.label}
          title={link.label}
          onclick={(e) => { e.stopPropagation(); void openExternal(link.url); }}
        ><Icon name={run.origin?.source === 'slack' ? 'slack' : 'external'} size={13} /></button>
      {/if}
      {#if primaryAction && primaryAction.action && primaryAction.label}
        {@const act = primaryAction}
        {@const actLabel = primaryAction.label}
        <button
          type="button"
          class="icon-btn reveal-on-hover extra-action"
          aria-label={actLabel}
          title={actLabel}
          onclick={(e) => { e.stopPropagation(); act.action?.(); }}
        ><Icon name={asIcon(act.icon, /stop/i.test(actLabel) ? 'stop' : 'play')} size={13} /></button>
      {/if}
      <button
        type="button"
        class="icon-btn reveal-on-hover"
        aria-label="Run actions"
        title="Run actions"
        onclick={(e) => { e.stopPropagation(); openMenu(e); }}
      ><Icon name="more" size={14} /></button>
    {/snippet}
  </InboxRow>
</div>

<style>
  @media (max-width: 640px) { .run-row .extra-action { display: none; } }
  .run-row { scroll-margin-block-start: var(--tools-height); border-block-end: 1px solid var(--separator); }
  .run-row :global(.tr-row) { border-radius: 0; }
  .run-row :global(.tr-row.selected) { background: var(--accent-soft); box-shadow: inset 3px 0 var(--accent-solid); }
  .run-row :global(.tr-row.selected .tr-title) { color: var(--accent-text); }
  .run-row[data-state='failed'] :global(.tr-status) { color: var(--danger); }
  .run-row.kbd-focus :global(.tr-row),
  .run-row:has(:global(.tr-main:focus-visible)) :global(.tr-row) { background: var(--accent-soft); }
  .run-row.kbd-focus :global(.tr-title),
  .run-row:has(:global(.tr-main:focus-visible)) :global(.tr-title) { color: var(--accent-text); }
  .run-row.kbd-focus {
    outline: 2px solid var(--accent-text);
    outline-offset: -2px;
  }
  .ctx { min-inline-size: 0; }
  .l3-wrap { display: flex; flex-direction: column; gap: 4px; min-inline-size: 0; width: 100%; }
  .run-bar {
    display: block; block-size: 2px; inline-size: 100%; max-inline-size: 180px;
    background: var(--border); border-radius: 999px; overflow: hidden;
  }
  .run-bar-fill { display: block; block-size: 100%; background: var(--accent-solid); }
</style>
