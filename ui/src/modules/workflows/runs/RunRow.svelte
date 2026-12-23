<script lang="ts">
  // One run in the Runs list: its state's icon, the workflow's name and one
  // plain reason under it (runWords.ts rowReason). Who started it shows when
  // that wasn't a person here; the rest (headline, repository, starter) is
  // the tooltip's and the details'. The `tr-*` names are the inbox rows'
  // hooks (keyboard walk, specs).
  import Icon, { asIcon, type IconName } from '../../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../../lib/contextmenu.svelte';
  import { openExternal } from '../../../lib/external';
  import { rowMenu } from '../../../lib/rowMenu';
  import { inboxDensity } from '../../../lib/stores/inboxDensity.svelte';
  import { headline, inboxFold, originIds, originLabel, originLink, rowReason, runContext, runWord, type InboxRun } from './runWords';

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

  const word = $derived(runWord(run.overview ?? { state: run.state, attention: [] }, { raw: run.status }).word);
  const reason = $derived(rowReason(run, now));
  const origin = $derived(run.origin?.kind === 'manual' ? '' : originLabel(run.origin));
  const link = $derived(originLink(run.origin));
  const menuItems = $derived(menu?.(run) ?? []);
  const primaryAction = $derived(
    menuItems.find((m) => !m.separator && typeof m.label === 'string' && (inboxFold(run.state) === 'recent' ? /^Run again/ : /^Stop run/).test(m.label)),
  );
  const icon = $derived.by((): [IconName, string] => {
    switch (run.state) {
      case 'needs_you': return [run.overview?.attention[0]?.kind === 'question' ? 'comment' : 'shield', 'warning'];
      case 'blocked': case 'exhausted': return ['shield', 'warning'];
      case 'running': return ['play', 'success'];
      case 'waiting': case 'queued': return ['clock', ''];
      case 'paused': return ['pause', ''];
      case 'failed': return ['x', 'danger'];
      case 'succeeded': return ['check', 'success'];
      default: return ['stop', ''];
    }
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

<div class="run-row tr-row reveal-host" class:kbd-focus={focused} class:selected data-testid="wf-run-row" data-run-id={run.id} data-state={run.state} data-inbox-density={inboxDensity.value}>
  <button type="button" class="tr-main" aria-current={selected ? 'true' : undefined} title={[runContext(run), headline(run)].filter(Boolean).join('\n')} onclick={() => onopen(run)} oncontextmenu={openMenu} use:rowMenu>
    <span class="g {icon[1]}"><Icon name={icon[0]} size={13} /></span>
    <span class="text">
      <span class="l1">
        <strong class="tr-title ellipsis" dir="auto">{run.workflowName}</strong>
        {#if origin}<span class="ctx ellipsis" dir="auto" title={originIds(run.origin) || undefined} data-testid="wf-run-row-context">{origin}</span>{/if}
        {#if unread}<span class="new" title="New since you last looked"><span class="sr-only">New</span></span>{/if}
      </span>
      <span class="l2"><span class="sr-only">{word}.</span><span class="ellipsis" dir="auto">{reason.text}</span>{#if reason.when}<span class="when">{reason.text ? ', ' : ''}{reason.when}</span>{/if}</span>
    </span>
  </button>
  <div class="actions reveal-on-hover">
    {#if link}
      <button type="button" class="icon-btn act extra-action" aria-label={link.label} title={link.label} onclick={() => void openExternal(link.url)}><Icon name={run.origin?.source === 'slack' ? 'slack' : 'external'} size={13} /></button>
    {/if}
    {#if primaryAction?.action && primaryAction.label}
      {@const act = primaryAction}
      <button type="button" class="icon-btn act extra-action" aria-label={act.label} title={act.label} onclick={() => act.action?.()}><Icon name={asIcon(act.icon, 'play')} size={13} /></button>
    {/if}
    <button type="button" class="icon-btn act" aria-label="Run actions" title="Run actions" onclick={openMenu}><Icon name="more" size={14} /></button>
  </div>
</div>

<style>
  .run-row { position: relative; display: flex; align-items: center; scroll-margin-block-start: var(--tools-height); border-radius: var(--radius-m); --under: var(--bg); }
  .run-row:hover { background: var(--hover); }
  .run-row.selected { background: var(--sel-fill); box-shadow: var(--sel-edge); --under: var(--sel-fill); }
  .run-row.kbd-focus { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .tr-main {
    flex: 1; display: flex; align-items: flex-start; gap: var(--sp-4); min-inline-size: 0; padding: var(--sp-3) var(--sp-4);
    border: 0; border-radius: var(--radius-m); background: transparent; color: var(--text); font: inherit; text-align: start; cursor: pointer;
  }
  .tr-main:focus-visible { outline-offset: -2px; }
  .g { display: inline-flex; flex: none; align-items: center; block-size: 18px; color: var(--text-dim); }
  .g.success { color: var(--success); }
  .g.warning { color: var(--warning); }
  .g.danger { color: var(--danger); }
  .text { flex: 1; display: flex; flex-direction: column; gap: var(--sp-1); min-inline-size: 0; }
  .l1, .l2 { display: flex; align-items: center; min-inline-size: 0; line-height: 18px; }
  .l1 { gap: var(--sp-3); }
  .l2 { color: var(--text-dim); font-size: var(--fs-s); }
  .tr-title { min-inline-size: 0; font-size: var(--fs-m); font-weight: 600; }
  .ctx { flex: 0 1 auto; min-inline-size: 0; color: var(--text-dim); font-size: var(--fs-s); }
  .when { flex: none; white-space: pre; font-variant-numeric: tabular-nums; }
  .new { flex: none; inline-size: 7px; block-size: 7px; margin-inline-start: auto; border-radius: 50%; background: var(--accent-solid); }
  .actions { position: absolute; inset-inline-end: var(--sp-2); inset-block-end: var(--sp-2); display: flex; border-radius: var(--radius-s); background: linear-gradient(var(--hover), var(--hover)), var(--under); }
  @media (hover: none), (pointer: coarse) {
    .actions { position: static; background: none; }
    .actions .act { inline-size: var(--hit-min); block-size: var(--hit-min); }
    .tr-main { min-block-size: 56px; padding-block: var(--sp-4); }
  }
  @media (max-width: 640px) { .extra-action { display: none; } }
  @media (min-width: 641px) and (hover: hover) and (pointer: fine) {
    .run-row[data-inbox-density='compact'] .tr-main { padding-block: var(--sp-2); }
    .run-row[data-inbox-density='comfortable'] .tr-main { padding-block: var(--sp-5); }
  }
</style>
