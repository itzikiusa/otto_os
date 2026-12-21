<script lang="ts">
  import { untrack } from 'svelte';
  import { plural } from '../../lib/plural';
  import { focusOnMount } from '../../lib/focusOnMount';
  import { sessionState } from '../../lib/status';
  import { updateBroadcast, type BroadcastUpdate, type BroadcastReceipts } from './broadcastReceipts';
  import { broadcastScope } from './viewFilters';
  import { toastError } from '../../lib/toastError';
  import { createPaneMountState } from './paneMountQueue.svelte';
  import { isTermParked } from '../../lib/components/termPark';
  // Split layout host: renders the nested split TREE (`layout.tree`) through the
  // recursive SplitNode, and owns the layout-wide keyboard chords + ⌘K commands.
  // Pane membership, fractions and focus live in the layout store — this file
  // only mounts the root and keeps the broadcast bar.
  import SplitNode from './SplitNode.svelte';
  import { ws, DB_PANE_ID } from '../../lib/stores/workspace.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { layout, presetItems, PICKER_ID_PREFIX, type Preset, type Rect, type Side } from '../../lib/stores/splitLayout.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { registry } from '../../lib/commands.svelte';
  import { api } from '../../lib/api/client';
  import { toasts } from '../../lib/toast.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import type { BroadcastResp } from '../../lib/api/types';
  import { inputRequestFocus } from './sessionOpsP5';
  import {
    matchSessionsToRoleArrangement,
    splitRoleRegistry,
    type NamedSplitArrangement,
  } from './splitRolePresets';

  /** Live pane geometry, read at call time — the keyboard move picks the
   *  geometric neighbour on the requested side, exactly like a tiling WM. */
  function paneRects(): Map<string, Rect> {
    return new Map(
      [...document.querySelectorAll<HTMLElement>('[data-pane-key]')].map((el) => [
        el.dataset.paneKey ?? '',
        el.getBoundingClientRect() as Rect,
      ]),
    );
  }

  /** After any layout move the caller re-focuses the pane so `activeSessionId`,
   *  the route and the navigator highlight follow (only focusPane routes). */
  function move(side: Side): void {
    layout.moveFocused(side, paneRects());
    ws.focusPane(layout.focusedIndex);
  }

  function preset(p: Preset): void {
    layout.applyPreset(p);
    ws.focusPane(layout.focusedIndex);
  }

  let inputRequestRev = $state(0);

  // Track panes requesting input (OT-05.25) so operators can jump straight back
  // to the last pane that requested input via ⌘⇧I, ⌘K, or the quick-jump pill.
  // `syncWaitingPanes` records ONLY new requests in true arrival order and
  // preserves order across rerenders and reconnects.
  $effect(() => {
    const waiting: Array<{ paneKey: string; sessionId: string; sessionName: string; reason: string }> = [];
    for (const leafNode of layout.leaves) {
      if (leafNode.ref.kind !== 'session' || leafNode.ref.id === DB_PANE_ID) continue;
      const sid = leafNode.ref.id;
      if (ws.needsYou[sid]) {
        const s = ws.getSession(sid);
        waiting.push({
          paneKey: leafNode.key,
          sessionId: sid,
          sessionName: s?.title ?? 'Session',
          reason: 'Waiting for input',
        });
      }
    }
    inputRequestFocus.syncWaitingPanes(waiting);
    // This invalidates the jump target. Reading the revision here would
    // subscribe this effect to its own write.
    untrack(() => {
      inputRequestRev += 1;
    });
  });

  function nextInputRequestTarget() {
    const mountedKeysSet = new Set(layout.leaves.map((l) => l.key));
    const mountedSessions = new Set(layout.leaves.map((l) => l.ref.id));
    return inputRequestFocus.lastRequestingPane({
      mountedPaneKeys: mountedKeysSet,
      mountedSessionIds: mountedSessions,
      excludePaneKey: layout.focusedLeaf?.key ?? null,
    });
  }

  const lastInputRequest = $derived.by(() => {
    void inputRequestRev;
    void ws.needsYou;
    return nextInputRequestTarget();
  });

  function focusLastInputPane(): void {
    const target = nextInputRequestTarget();
    if (!target) return;
    const idx = layout.leaves.findIndex(
      (l) => l.key === target.paneKey || l.ref.id === target.sessionId,
    );
    if (idx >= 0) {
      ws.focusPane(idx);
    }
  }

  let savedRoleVersion = $state(0);
  const roleArrangements = $derived.by(() => {
    void savedRoleVersion;
    return splitRoleRegistry.list();
  });

  async function saveRoleArrangement(): Promise<void> {
    const name = (
      await confirmer.promptText('Name this split arrangement by repository role (e.g. Backend + Frontend).', {
        title: 'Save role split arrangement',
        confirmLabel: 'Save',
        placeholder: 'Backend + Frontend',
      })
    )?.trim();
    if (!name) return;
    const slots = layout.leaves
      .filter((l) => l.ref.kind === 'session' && l.ref.id !== DB_PANE_ID)
      .map((l, idx) => {
        const s = ws.getSession(l.ref.id);
        const existingRole = splitRoleRegistry.roleForSession(l.ref.id);
        const folder = s?.cwd?.split('/').filter(Boolean).at(-1);
        return {
          role: existingRole ?? folder ?? `Pane ${idx + 1}`,
          repoHint: folder,
          sessionId: l.ref.id,
        };
      });
    const arr = splitRoleRegistry.save({ name, preset: layout.axis === 'row' ? 'rows' : 'cols', slots });
    const matches = matchSessionsToRoleArrangement(
      arr,
      ws.sessions.map((s) => ({ id: s.id, name: s.title, cwd: s.cwd })),
    );
    splitRoleRegistry.applyBindings(arr.id, matches);
    savedRoleVersion++;
    toasts.info('Split arrangement saved', `Saved “${arr.name}” with ${plural(arr.slots.length, 'role')}.`);
  }

  function applyRoleArrangement(arr: NamedSplitArrangement): void {
    const prevFocusedSessionId =
      layout.focusedLeaf?.ref.kind === 'session'
        ? layout.focusedLeaf.ref.id
        : ws.activeSessionId;
    const matches = matchSessionsToRoleArrangement(
      arr,
      ws.sessions.map((s) => ({ id: s.id, name: s.title, cwd: s.cwd })),
    );
    const refs = matches
      .filter((m): m is typeof m & { sessionId: string } => !!m.sessionId)
      .map((m) => ({ kind: 'session' as const, id: m.sessionId }));
    if (refs.length === 0) return;
    layout.layoutSessions(refs, arr.preset);
    splitRoleRegistry.applyBindings(arr.id, matches);
    savedRoleVersion++;
    const preservedIdx = prevFocusedSessionId
      ? layout.leaves.findIndex(
          (l) => l.ref.kind === 'session' && l.ref.id === prevFocusedSessionId,
        )
      : -1;
    ws.focusPane(preservedIdx >= 0 ? preservedIdx : layout.focusedIndex);
    toasts.info('Role layout applied', `Switched to “${arr.name}”.`);
  }

  function roleMenuItems(): MenuItem[] {
    const items: MenuItem[] = [
      { label: 'Save arrangement by repo role…', icon: 'tag', action: () => void saveRoleArrangement() },
    ];
    for (const arr of roleArrangements) {
      items.push({
        label: `Role: ${arr.name}`,
        icon: 'layout',
        action: () => applyRoleArrangement(arr),
      });
    }
    return items;
  }

  // ── ⌘⌥ chords + ⌘K commands ──────────────────────────────────────────────
  // Capture phase: xterm turns modified arrows into CSI sequences and cancels
  // the DOM event in its own textarea handler, and QueryEditor binds ⌘⌥←/→ in
  // capture too — a bubble listener would never see the chord over a terminal.
  $effect(() => {
    if (layout.panes.length < 2) return;
    const SIDES: Record<string, Side> = {
      ArrowLeft: 'left',
      ArrowRight: 'right',
      ArrowUp: 'up',
      ArrowDown: 'down',
    };
    const h = (e: KeyboardEvent): void => {
      if ((e.metaKey || e.ctrlKey) && e.shiftKey && !e.altKey && e.code === 'KeyI') {
        e.preventDefault();
        e.stopPropagation();
        focusLastInputPane();
        return;
      }
      if (!(e.metaKey || e.ctrlKey) || !e.altKey || e.shiftKey) return;
      // Inside a Database pane ⌘⌥←/→ stay with the query editor (tab switch).
      if (document.activeElement?.closest('.db-pane')) return;
      const side = SIDES[e.key];
      // `e.code`, not `e.key`: with ⌥ held macOS delivers the ALTERED character
      // (⌘⌥S → `e.key === 'ß'`), so a key comparison is dead on the only shipped
      // platform. QueryEditor's ⌥⌘T/W use `e.code` for the same reason.
      if (!side && e.code !== 'KeyS') return;
      e.preventDefault();
      e.stopPropagation();
      if (side) move(side);
      else {
        layout.swapWithNext();
        ws.focusPane(layout.focusedIndex);
      }
    };
    window.addEventListener('keydown', h, { capture: true });
    const unregister = registry.register('pane-layout', [
      { id: 'layout.move-left', title: 'Move pane left', group: 'Pane', shortcut: '⌘⌥←', keywords: 'split pane arrange tile', run: () => move('left') },
      { id: 'layout.move-right', title: 'Move pane right', group: 'Pane', shortcut: '⌘⌥→', keywords: 'split pane arrange tile', run: () => move('right') },
      { id: 'layout.move-up', title: 'Move pane up', group: 'Pane', shortcut: '⌘⌥↑', keywords: 'split pane arrange tile', run: () => move('up') },
      { id: 'layout.move-down', title: 'Move pane down', group: 'Pane', shortcut: '⌘⌥↓', keywords: 'split pane arrange tile', run: () => move('down') },
      {
        id: 'layout.swap-next',
        title: 'Swap pane with next',
        group: 'Pane',
        shortcut: '⌘⌥S',
        keywords: 'split pane arrange tile',
        run: () => {
          layout.swapWithNext();
          ws.focusPane(layout.focusedIndex);
        },
      },
      { id: 'layout.preset-cols', title: 'Use equal-columns layout', group: 'Pane', keywords: 'split pane arrange tile', run: () => preset('cols') },
      { id: 'layout.preset-rows', title: 'Use equal-rows layout', group: 'Pane', keywords: 'split pane arrange tile', run: () => preset('rows') },
      { id: 'layout.preset-one-two-below', title: 'Use one-above-two layout', group: 'Pane', keywords: 'split pane arrange tile', run: () => preset('one-two-below') },
      { id: 'layout.preset-one-two-beside', title: 'Use one-beside-two layout', group: 'Pane', keywords: 'split pane arrange tile', run: () => preset('one-two-beside') },
      { id: 'layout.preset-grid', title: 'Use grid layout', group: 'Pane', keywords: 'split pane arrange tile', run: () => preset('grid') },
      { id: 'layout.focus-last-input', title: 'Focus last pane that requested input', group: 'Pane', shortcut: '⌘⇧I', keywords: 'focus input prompt waiting pane', run: focusLastInputPane },
      { id: 'layout.save-role-arrangement', title: 'Save split arrangement by repository role', group: 'Pane', keywords: 'split role preset repository layout', run: () => void saveRoleArrangement() },
    ]);
    return () => {
      window.removeEventListener('keydown', h, { capture: true });
      unregister();
    };
  });

  // ── Broadcast-input mode ────────────────────────────────────────────────
  // When on (only available with ≥2 panes), a compose bar appears above the
  // tree; pressing Enter relays the text to all visible session panes via
  // the existing `POST /workspaces/{id}/broadcast` endpoint (targets only
  // the pane session ids, not every live session in the workspace).
  let broadcastMode = $state(false);
  let broadcastText = $state('');
  let broadcastBusy = $state(false);
  let broadcastToggleBtn = $state<HTMLButtonElement | null>(null);

  // Deduped: split() clones the focused id into the new pane, so a raw pane
  // list can carry the same session twice — the broadcast would hit it twice.
  // Terminals only, and scoped strictly to actually visible panes (zoomed pane
  // or active phone pane never broadcasts to hidden panes).
  const maxLeaf = $derived(
    ws.maximizedId && layout.leaves.length > 1
      ? layout.focusedLeaf
      : null,
  );
  // Opening another tab while zoomed should replace the visible pane.
  $effect(() => {
    if (maxLeaf && ws.maximizedId !== maxLeaf.ref.id) ws.maximizedId = maxLeaf.ref.id;
  });
  const phoneLeaf = $derived(
    viewport.isPhone && layout.leaves.length > 1
      ? (layout.leaves[layout.focusedIndex] ?? layout.leaves[0] ?? null)
      : null,
  );
  const visibleLeaf = $derived(maxLeaf ?? phoneLeaf);
  const visiblePaneIds = $derived(visibleLeaf ? [visibleLeaf.ref.id] : ws.panes);
  const broadcastTargets = $derived.by(() => {
    const threadPaneSet = new Set(ws.threadPanes);
    return [...new Set(visiblePaneIds.filter((id) => id !== DB_PANE_ID && !id.startsWith(PICKER_ID_PREFIX) && !threadPaneSet.has(id)))];
  });
  const broadcastTargetSet = $derived(new Set(broadcastTargets));

  // The target sessions determine the workspace, including scratch. Never
  // silently skip a pane belonging to another workspace.
  const targetWorkspace = $derived(broadcastScope(broadcastTargets, ws.sessions));
  const broadcastable = $derived(targetWorkspace !== null);

  let failedTargets = $state.raw<string[]>([]);
  let failedDraft = $state<string | null>(null);
  const retryMissedTargets = $derived(failedTargets.filter((id) => broadcastTargetSet.has(id)));
  const retryHidden = $derived(failedTargets.length > 0 && retryMissedTargets.length === 0);

  // Auto-disable broadcast mode when visible panes collapse to 1 or 0, or when
  // the targets stop being broadcastable (panes from different workspaces).
  $effect(() => {
    if (broadcastTargets.length < 2 || !broadcastable) {
      broadcastMode = false;
    }
  });

  let receipts = $state.raw<BroadcastReceipts | null>(null);
  function recipientLabel(id: string): string {
    const session = ws.getSession(id);
    if (!session || session.workspace_id !== targetWorkspace) return 'Session · Unavailable';
    return (session.title || session.provider || 'Session') + ' · ' + sessionState(session, ws.statusMap[id]).label;
  }
  const record = (event: BroadcastUpdate) => { receipts = updateBroadcast(receipts, event); };
  async function sendBroadcast(onreceipt?: (event: BroadcastUpdate) => void): Promise<void> {
    const text = broadcastText.trim();
    // Zooming or switching panes must never turn a retry into a fresh broadcast.
    const intended = failedDraft === text ? [...failedTargets] : [...broadcastTargets];
    const targetSet = new Set(broadcastTargets);
    const targets = intended.filter((id) => targetSet.has(id));
    if (!text || broadcastBusy || !targetWorkspace || targets.length === 0) return;
    const scope = targetWorkspace;
    broadcastBusy = true;
    const batch = { workspace: scope, targets, retry: failedDraft === text };
    onreceipt?.(batch);
    try {
      const resp = await api.post<BroadcastResp>(
        `/workspaces/${scope}/broadcast`,
        { text, session_ids: targets },
      );
      onreceipt?.({ ...batch, delivered: resp.session_ids });
      const delivered = new Set(resp.session_ids);
      const missed = intended.filter((id) => !delivered.has(id));
      const n = resp.session_ids.length;
      if (missed.length > 0) {
        failedTargets = missed;
        failedDraft = text;
        toasts.warn('Broadcast partially delivered', `Delivered to ${n} of ${intended.length} sessions. Draft kept so you can retry the remaining ${plural(missed.length, 'session')}.`);
      } else {
        failedTargets = [];
        failedDraft = null;
        if (targetWorkspace === scope && broadcastText.trim() === text) broadcastText = '';
        toasts.info('Broadcast sent', `Delivered to ${plural(n, 'session')}.`);
      }
    } catch (e) {
      onreceipt?.({ ...batch, delivered: null });
      toastError('Couldn’t send the broadcast', e);
    } finally {
      broadcastBusy = false;
    }
  }

  // Progressive priority-first mount for multi-pane splits: Frame 0 mounts ONLY
  // the focused terminal pane; remaining session panes hydrate one at a time.
  const sessionLeafKeys = $derived(
    layout.leaves
      .filter((l) => l.ref.kind === 'session' && l.ref.id !== DB_PANE_ID)
      .map((l) => l.key),
  );
  const priorityLeafKey = $derived.by(() => {
    const focused = layout.leaves[layout.focusedIndex];
    if (focused && focused.ref.kind === 'session' && focused.ref.id !== DB_PANE_ID) return focused.key;
    return sessionLeafKeys[0] ?? null;
  });
  const leafSessionByKey = $derived(new Map(layout.leaves.map((l) => [l.key, l.ref.id])));
  const paneMounts = createPaneMountState(() => ws.currentId, () => sessionLeafKeys, () => priorityLeafKey, {
    isFast: (key) => {
      const sid = leafSessionByKey.get(key);
      return !!sid && isTermParked(sid);
    },
  });
  const mountedKeys = $derived(paneMounts.mounted);

  function onBroadcastKeydown(e: KeyboardEvent, onreceipt?: (event: BroadcastUpdate) => void): void {
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === 'Enter' && !e.shiftKey) {
      e.preventDefault();
      void sendBroadcast(onreceipt);
    }
    if (e.key === 'Escape') {
      e.preventDefault();
      broadcastMode = false;
      broadcastText = '';
      failedTargets = [];
      failedDraft = null;
      broadcastToggleBtn?.focus();
    }
  }
</script>

<div class="splits" class:has-broadcast={broadcastMode}>
  {#if broadcastTargets.length >= 2 && !broadcastable}
    <p class="hint">Broadcast requires every selected session to belong to the same workspace.</p>
  {/if}
  {#if ws.panes.length >= 2 && !visibleLeaf}
    <div class="broadcast-bar-wrap">
      {#if broadcastTargets.length >= 2 && broadcastable}
        <button
          bind:this={broadcastToggleBtn}
          type="button"
          class="btn small broadcast-toggle"
          class:active={broadcastMode}
          aria-pressed={broadcastMode}
          onclick={() => { broadcastMode = !broadcastMode; }}
          title={broadcastMode ? 'Exit broadcast mode (Esc)' : 'Type once, send to every visible session'}
        ><Icon name="send" size={12} />{broadcastMode ? 'Exit broadcast' : 'Broadcast'}</button>
      {/if}
      {#if broadcastMode}
        <input dir="auto"
          class="broadcast-input"
          aria-label="Broadcast message"
          bind:value={broadcastText}
          oninput={() => { receipts = null; if (failedTargets.length) { failedTargets = []; failedDraft = null; } }}
          placeholder="Send to all visible sessions — Enter to send"
          disabled={broadcastBusy}
          use:focusOnMount
          onkeydown={(e) => onBroadcastKeydown(e, record)}
        />
        <button
          type="button"
          class="btn small primary"
          disabled={broadcastBusy || retryHidden || broadcastText.trim() === ''}
          onclick={() => void sendBroadcast(record)}
        >{broadcastBusy ? 'Sending…' : retryHidden ? 'Show a missed session to retry' : retryMissedTargets.length > 0 ? `Resend to ${retryMissedTargets.length} missed` : `Send to ${broadcastTargets.length}`}</button>
      {:else}
        {#if lastInputRequest}
          <button
            type="button"
            class="btn small ghost"
            onclick={focusLastInputPane}
            title={`Focus ${lastInputRequest.sessionName} (${lastInputRequest.reason}) — ⌘⇧I`}
            data-testid="focus-last-input-pane"
          ><Icon name="zap" size={12} />Input needed: {lastInputRequest.sessionName}</button>
        {/if}
        <span class="bar-grow"></span>
        <button
          type="button"
          class="btn small ghost"
          aria-haspopup="menu"
          title="Split layout presets and pane options"
          onclick={(e) => ctxMenu.showAt(e.currentTarget, [
            { label: 'Split with fresh session…', icon: 'plus', action: () => ws.split('col', 'fresh') },
            { label: 'Mirror focused session beside', icon: 'split', action: () => ws.split('col', 'mirror') },
            { separator: true },
            ...roleMenuItems(),
            { separator: true },
            ...presetItems(),
          ])}
        >Layout <Icon name="chevronDown" size={12} /></button>
      {/if}
    </div>
  {/if}
  {#if broadcastMode && targetWorkspace}
    <div class="broadcast-preview" aria-label="Broadcast recipients" role="group">
      <strong>{ws.workspaceById.get(targetWorkspace)?.name ?? (ws.scratch?.id === targetWorkspace ? 'Scratch' : 'Workspace')}</strong>
      {#each broadcastTargets as id (id)}
        {@const receipt = receipts?.workspace === targetWorkspace ? receipts.states.get(id) : undefined}
        <span class="recipient">
          {recipientLabel(id)}
          {#if receipt}<strong class:missed={receipt === 'Missed' || receipt === 'Unconfirmed'}> · {receipt}</strong>
          {:else if failedTargets.length} · Excluded from retry{/if}
        </span>
      {/each}
    </div>
  {/if}
  <div class="tree">
    {#if layout.tree}
      <!-- On a phone (≤640px), multi-pane splits persisted from desktop would
           crush terminals to ~175px wide: focus the active leaf full-width
           without destroying the saved desktop layout (TabBar switches tabs). -->
      <SplitNode node={visibleLeaf ?? layout.tree} {mountedKeys} />
    {/if}
  </div>
</div>

<style>
  .splits {
    position: relative;
    height: 100%;
    padding: 8px;
    display: flex;
    flex-direction: column;
  }
  .splits.has-broadcast {
    padding-bottom: 0;
  }
  .broadcast-bar-wrap {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 0 4px 0;
    flex-shrink: 0;
    font-variant-numeric: tabular-nums;
  }
  .broadcast-preview {
    display: flex; align-items: baseline; flex-wrap: wrap; gap: 6px;
    max-block-size: 20%; overflow-y: auto; padding-block: 4px;
    font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere;
  }
  .recipient { background: var(--surface-2); padding: 4px 6px; border-radius: var(--radius-s); }
  .recipient strong { color: var(--text); }
  .recipient .missed { color: var(--warning); }
  .broadcast-toggle {
    gap: 4px;
  }
  .bar-grow {
    flex: 1;
  }
  .broadcast-toggle.active {
    border-color: var(--border);
    color: var(--text);
    background: var(--sel-fill);
  }
  .broadcast-input {
    flex: 1;
    min-width: 0;
    height: 26px;
    padding: 0 8px;
    font-size: var(--fs-s);
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    color: var(--text);
  }
  /* The root fills the host; every nested track is sized by SplitNode. */
  .tree {
    flex: 1;
    min-height: 0;
    display: grid;
  }
  .tree > :global(*) {
    min-width: 0;
    min-height: 0;
  }
</style>
