<script lang="ts">
  // Agent UI control safety bar:
  // - Pre-focus pane intent reveal (OT-24.17)
  // - Automatic navigation suspension during active human text selection (OT-24.18)
  // - One-shortcut reclaim control of every driven pane: Cmd/Ctrl+Shift+Escape (OT-24.19)
  // - Grouped readable activity trail of agent UI actions (OT-24.16)
  import { onMount } from 'svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import { uiControl } from '../../lib/stores/uiControl.svelte';
  import { toastError } from '../../lib/toastError';
  import { mcpCpExtraApi } from './cp-api';
  import {
    type AgentUiActivityGroup,
    type DrivenPaneEntry,
    type HumanSelectionState,
    type PaneFocusIntent,
  } from './agentUiControl';
  import {
    mountGlobalAgentUiSafety,
    reclaimAllAgentUiControl,
    subscribePreFocusIntent,
  } from './agentUiShellMount';

  interface Props {
    refreshKey?: number;
    activePane?: string;
    inspectActivity?: boolean;
  }
  let { refreshKey = 0, activePane = 'mcp', inspectActivity = false }: Props = $props();

  let drivenPanes = $state.raw<DrivenPaneEntry[]>([]);
  let trailGroups = $state.raw<AgentUiActivityGroup[]>([]);
  let latestIntent = $state.raw<PaneFocusIntent | null>(null);
  let selectionState = $state<HumanSelectionState>({
    has_active_selection: false,
    selection_pane: null,
    selection_length: 0,
  });
  let trailOpen = $state(false);
  let reclaiming = $state(false);

  let requestId = 0;
  async function load(): Promise<void> {
    const id = ++requestId;
    try {
      const [panesRes, trailRes] = await Promise.all([
        mcpCpExtraApi.uiDrivenPanes().catch(() => null),
        mcpCpExtraApi.uiActivityTrail().catch(() => null),
      ]);
      if (id !== requestId) return;
      if (panesRes) {
        drivenPanes = panesRes.panes;
        // OT-24.17: surface the live pending pre-focus intent BEFORE focus switches.
        latestIntent = panesRes.pending_intent ?? null;
        if (panesRes.selection) selectionState = panesRes.selection;
      }
      if (trailRes) trailGroups = trailRes.groups;
    } catch {
      // Non-blocking safety bar.
    }
  }

  // Also reflect the live shell uiControl driving target when an agent is mid-command.
  const activeIntent = $derived.by((): PaneFocusIntent | null => {
    if (latestIntent) return latestIntent;
    const d = uiControl.driving;
    if (!d || d.running <= 0) return null;
    return {
      intent_id: `driving-${d.agent.session_id}`,
      session_id: d.agent.session_id,
      agent_name: d.agent.title || d.agent.provider,
      tool_name: d.current ?? 'ui_command',
      target_pane: d.module,
      target_route: `/${d.module}`,
      action_summary: d.current ?? 'Driving pane',
      will_switch_focus: true,
      decision: 'allowed',
      executed: true,
      reason: `Agent intends to control pane '${d.module}'`,
      announced_at: new Date(d.lastAt).toISOString(),
    };
  });

  function extraSessionIds(): string[] {
    const ids = drivenPanes.map((p) => p.session_id);
    if (latestIntent?.session_id) ids.push(latestIntent.session_id);
    return ids;
  }

  async function reclaimAll(): Promise<void> {
    if (reclaiming) return;
    reclaiming = true;
    try {
      // The shared onReclaimed callback refreshes both button and shortcut actions.
      await reclaimAllAgentUiControl(extraSessionIds());
    } catch (e) {
      toastError('Couldn’t reclaim driven panes', e);
    } finally {
      reclaiming = false;
    }
  }

  // Mount through the deduplicated global safety singleton so mounting in BOTH
  // the shared shell (`App.svelte`) and `AgentUiControlBar` registers only ONE
  // `selectionchange` and ONE `Cmd/Ctrl+Shift+Escape` listener (OT-24.18 & OT-24.19).
  onMount(() => {
    const unsubIntent = subscribePreFocusIntent((intent) => {
      latestIntent = intent;
    });
    const unmountSafety = mountGlobalAgentUiSafety({
      getActivePane: () => activePane,
      getExtraSessionIds: extraSessionIds,
      onSelectionChange: (next) => {
        selectionState = next;
      },
      onReclaimed: () => {
        drivenPanes = [];
        latestIntent = null;
        void load();
      },
    });
    return () => {
      unsubIntent();
      unmountSafety();
    };
  });

  // Keep selection and reclaim listeners live even on an idle overview.
  // Read server history on inspection, explicit refresh or a new driving session.
  const drivingSession = $derived(uiControl.driving?.agent.session_id);
  let lastRefresh = 0;
  $effect(() => {
    const session = drivingSession;
    const requested = refreshKey !== lastRefresh;
    lastRefresh = refreshKey;
    if (inspectActivity || session || requested) void load();
  });

  const showBar = $derived(
    drivenPanes.length > 0 ||
      activeIntent !== null ||
      selectionState.has_active_selection ||
      trailGroups.length > 0,
  );
</script>

{#if showBar}
  <section class="uib-wrap" data-testid="mcp-agent-ui-control">
    <div class="uib-row">
      <div class="uib-status">
        <Icon name="shield" size={14} />
        <span class="uib-title">Agent UI control</span>
        {#if drivenPanes.length > 0}
          <Badge
            tone="info"
            label={`${drivenPanes.length} driven pane(s): ${drivenPanes.map((p) => p.pane_key).join(', ')}`}
            dot
          />
        {/if}
        {#if selectionState.has_active_selection}
          <Badge
            tone="warn"
            label="Navigation suspended while selecting text"
            title="Automated agent focus switches pause automatically while you have an active text selection."
          />
        {/if}
        {#if activeIntent}
          <span class="uib-intent" data-testid="mcp-agent-next-focus">
            Next focus: <strong>{activeIntent.target_pane}</strong>
            {#if activeIntent.target_route && activeIntent.target_route !== `/${activeIntent.target_pane}`}
              <span>({activeIntent.target_route}{activeIntent.placement ? ` · ${activeIntent.placement}` : ''})</span>
            {:else if activeIntent.placement}
              <span>({activeIntent.placement})</span>
            {/if}
            via <code>{activeIntent.tool_name}</code>
          </span>
        {/if}
      </div>

      <div class="uib-actions">
        {#if trailGroups.length > 0}
          <button
            type="button"
            class="btn small ghost"
            aria-expanded={trailOpen}
            onclick={() => (trailOpen = !trailOpen)}
          >
            {trailOpen ? 'Hide UI trail' : `UI trail (${trailGroups.length})`}
          </button>
        {/if}
        <button
          type="button"
          class="btn small"
          disabled={reclaiming}
          onclick={() => void reclaimAll()}
          title="Reclaim control of every agent-driven pane (Cmd+Shift+Escape)"
        >
          Reclaim all panes <kbd class="uib-kbd">⇧⌘⎋</kbd>
        </button>
      </div>
    </div>

    {#if trailOpen && trailGroups.length > 0}
      <div class="uib-trail" data-testid="mcp-agent-ui-trail">
        {#each trailGroups as g (g.group_key)}
          <div class="uib-group">
            <div class="uib-group-head">
              <strong>{g.headline}</strong>
              <Badge tone="neutral" label={g.turn_id} />
            </div>
            <ul class="uib-actions-list">
              {#each g.actions as act (act.id)}
                <li>
                  <Badge tone={act.executed ? 'ok' : 'warn'} label={act.decision} />
                  <code>{act.tool_name}</code>
                  <span class="uib-dim">→ {act.target_pane} · {act.action_summary}</span>
                </li>
              {/each}
            </ul>
          </div>
        {/each}
      </div>
    {/if}
  </section>
{/if}

<style>
  .uib-wrap {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-2) var(--sp-3);
    border-block-end: 1px solid var(--border);
    background: var(--surface);
    font-size: var(--fs-s);
  }
  .uib-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
  }
  .uib-status {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
    min-inline-size: 0;
  }
  .uib-title {
    font-weight: 600;
    color: var(--text);
  }
  .uib-intent {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  .uib-intent strong {
    font-weight: 600;
    color: var(--text);
  }
  .uib-actions {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
  }
  .uib-kbd {
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    margin-inline-start: 4px;
    color: var(--text-dim);
  }
  .uib-trail {
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
    padding: var(--sp-2);
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--bg);
  }
  .uib-group {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
  }
  .uib-group-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    font-size: var(--fs-xs);
  }
  .uib-group-head strong {
    font-weight: 600;
  }
  .uib-actions-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
  }
  .uib-actions-list li {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--sp-2);
  }
  .uib-dim {
    color: var(--text-dim);
  }
  code {
    font-family: var(--font-mono);
  }
</style>
