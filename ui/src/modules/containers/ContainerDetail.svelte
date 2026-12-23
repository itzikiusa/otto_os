<script lang="ts">
  // Right detail pane for the selected container: header with lifecycle
  // controls, shared <Tabs> strip (Overview / Logs / Terminal / Stats), and
  // on-demand secret reveal loading for Overview.
  import { untrack } from 'svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import Badge from '../../lib/components/Badge.svelte';
  import Tabs, { type TabItem } from '../../lib/components/Tabs.svelte';
  import LazyMount from '../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../lib/lazy-component.svelte';
  import ContainerOverviewTab from './ContainerOverviewTab.svelte';
  import { api } from '../../lib/api/client';
  import { inLane } from '../../lib/api/lane';
  import { keepIfSame } from '../../lib/quietRead';

  const ContainerLogsTab = lazyComponent(() => import('./ContainerLogsTab.svelte'));
  const ContainerTerminalTab = lazyComponent(() => import('./ContainerTerminalTab.svelte'));
  const ContainerStatsTab = lazyComponent(() => import('./ContainerStatsTab.svelte'));
  import { containersApi } from '../../lib/api/containers';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import { copyWithToast } from '../../lib/clipboard';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import type { ContainerDetail, ContainerSummary } from '../../lib/api/types/containers';
  import type { ContainerLifecycleAction } from './containersStore.svelte';
  import {
    containerHealthInfo,
    containerStateInfo,
    type ContainerDetailTab,
  } from './containers-util';

  interface Props {
    container: ContainerSummary;
    contextKey: string;
    tab: ContainerDetailTab;
    busy: boolean;
    dockerCliAvailable: boolean;
    refreshTick: number;
    /** Bumped by the page's background poll: re-inspect without a trace. */
    liveTick?: number;
    ontabchange: (t: ContainerDetailTab) => void;
    onaction: (c: ContainerSummary, action: ContainerLifecycleAction) => void;
  }

  let {
    container,
    contextKey,
    tab,
    busy,
    dockerCliAvailable,
    refreshTick,
    liveTick = 0,
    ontabchange,
    onaction,
  }: Props = $props();

  const SECRET_REVEAL_TTL_MS = 60_000;

  let detail = $state.raw<ContainerDetail | null>(null);
  let detailTick = $state(-1);
  let detailLive = $state(0);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let revealingSecret = $state(false);
  let revealedValues = $state<Map<string, string>>(new Map());
  let loadSeq = 0;
  let activeAbort: AbortController | null = null;
  let loadedForId: string | null = null;
  const revealTimers = new Map<string, ReturnType<typeof setTimeout>>();

  const revealedKeys = $derived<ReadonlySet<string>>(new Set(revealedValues.keys()));

  const DETAIL_TABS: readonly TabItem<ContainerDetailTab>[] = [
    { id: 'overview', label: 'Overview', icon: 'info' },
    { id: 'logs', label: 'Logs', icon: 'editorLines' },
    { id: 'terminal', label: 'Terminal', icon: 'terminal' },
    { id: 'stats', label: 'Stats', icon: 'gauge' },
  ];

  function clearRevealTimer(key: string): void {
    const t = revealTimers.get(key);
    if (t !== undefined) {
      clearTimeout(t);
      revealTimers.delete(key);
    }
  }

  let secretSeq = 0;

  function clearRevealedSecrets(): void {
    secretSeq++;
    for (const t of revealTimers.values()) clearTimeout(t);
    revealTimers.clear();
    if (revealedValues.size > 0) {
      revealedValues = new Map();
    }
    revealingSecret = false;
  }

  async function loadDetail(): Promise<void> {
    activeAbort?.abort();
    const ac = new AbortController();
    activeAbort = ac;
    const seq = ++loadSeq;
    const targetId = container.id;
    const tick = refreshTick;
    const live = liveTick;
    loading = !detail;
    error = null;
    try {
      // Always inspect masked so plaintext secrets are never retained across refreshes.
      const d = await containersApi.inspect(targetId, ac.signal);
      if (seq !== loadSeq || ac.signal.aborted || container.id !== targetId) return;
      detail = d;
      loadedForId = targetId;
      detailTick = tick;
      detailLive = live;
    } catch (e) {
      if (seq !== loadSeq || ac.signal.aborted || container.id !== targetId) return;
      error = loadErrorText(e);
    } finally {
      if (seq === loadSeq) loading = false;
    }
  }

  /** Background re-inspect: no loading state, revealed values stay, a failed
   *  read keeps what is shown, and a normal read always wins. One at a time: a
   *  slow engine's answer is used, though the list was read again meanwhile. */
  let inspecting = false;
  async function refreshDetailQuietly(): Promise<void> {
    if (tab !== 'overview' || loading || inspecting) return;
    inspecting = true;
    const seq = loadSeq;
    const targetId = container.id;
    const live = liveTick;
    try {
      const d = await inLane('bg', () => containersApi.inspect(targetId));
      if (seq !== loadSeq || container.id !== targetId) return;
      detail = keepIfSame(detail, d);
      error = null;
      loadedForId = targetId;
      detailTick = refreshTick;
      detailLive = live;
    } catch {
      // The next poll reads again.
    } finally {
      inspecting = false;
    }
  }

  $effect(() => {
    if (liveTick) untrack(() => void refreshDetailQuietly());
  });

  // The id, not the row: a poll replaces the row object ("Up 6 minutes").
  const containerId = $derived(container.id);

  $effect(() => {
    const id = containerId;
    const tick = refreshTick;
    const activeTab = tab;
    untrack(() => {
      if (detail?.id !== id) {
        detail = null;
        error = null;
        clearRevealedSecrets();
        loadedForId = null;
        detailTick = -1;
      }
      if (activeTab !== 'overview') {
        clearRevealedSecrets();
      } else if (loadedForId !== id || detailTick !== tick) {
        void loadDetail();
      }
    });
    return () => {
      activeAbort?.abort();
      activeAbort = null;
      clearRevealedSecrets();
    };
  });

  async function toggleSecret(key: string): Promise<void> {
    if (revealedValues.has(key)) {
      clearRevealTimer(key);
      const next = new Map(revealedValues);
      next.delete(key);
      revealedValues = next;
      return;
    }
    const targetId = container.id;
    const seq = loadSeq;
    const sSeq = secretSeq;
    revealingSecret = true;
    try {
      // Request ONLY the selected secret key; never store all unmasked secrets on `detail`.
      const d = await api.post<ContainerDetail>(
        `/containers/${encodeURIComponent(targetId)}/secrets/reveal`,
        { key },
      );
      if (d.id !== container.id || seq !== loadSeq || sSeq !== secretSeq || tab !== 'overview') return;
      const entry = d.env.find((e) => e.key === key && !e.masked);
      if (!entry) return;
      const next = new Map(revealedValues);
      next.set(key, entry.value);
      revealedValues = next;
      clearRevealTimer(key);
      revealTimers.set(
        key,
        setTimeout(() => {
          revealTimers.delete(key);
          if (revealedValues.has(key)) {
            const trimmed = new Map(revealedValues);
            trimmed.delete(key);
            revealedValues = trimmed;
          }
        }, SECRET_REVEAL_TTL_MS),
      );
    } catch (e) {
      if (seq === loadSeq && sSeq === secretSeq && tab === 'overview' && container.id === targetId) {
        toastError('Couldn’t reveal secret value', e);
      }
    } finally {
      if (seq === loadSeq && sSeq === secretSeq) revealingSecret = false;
    }
  }

  // Only trust cached inspect lifecycle state when it matches the latest inventory refresh;
  // otherwise prefer the freshly refreshed container summary so Logs/Stats/Header never drift.
  const freshDetail = $derived(
    detail && detail.id === container.id && detailTick === refreshTick && detailLive === liveTick ? detail : null,
  );
  const effectiveState = $derived(freshDetail?.state ?? container.state);
  const effectiveHealth = $derived(freshDetail?.health ?? container.health);
  const stateBadge = $derived(containerStateInfo(effectiveState));
  const healthBadge = $derived(containerHealthInfo(effectiveHealth));
  const isRunning = $derived(effectiveState.toLowerCase() === 'running');
  const isPaused = $derived(effectiveState.toLowerCase() === 'paused');
  /** One action follows the state (Resume / Stop / Start); the rest — and
   *  Remove, never beside Stop — sit in ⋯. */
  const diagnostic = $derived(tab === 'logs' || tab === 'stats');
  function moreMenu(e: MouseEvent): void {
    const target = container;
    const items: MenuItem[] = [];
    if (diagnostic) {
      const action = isPaused ? 'unpause' : isRunning ? 'stop' : 'start';
      const label = isPaused ? 'Resume' : isRunning ? 'Stop' : 'Start';
      items.push({ label: `${label} ${target.name}`, disabled: busy, action: () => onaction(target, action) });
    }
    if (isRunning) {
      items.push(
        { label: 'Restart…', icon: 'refresh', disabled: busy, action: () => onaction(target, 'restart') },
        { label: 'Pause', icon: 'pause', disabled: busy, action: () => onaction(target, 'pause') },
        { separator: true },
        { label: 'Kill (SIGKILL)…', icon: 'zap', danger: true, disabled: busy, action: () => onaction(target, 'kill') },
      );
    } else if (isPaused) {
      items.push(
        { label: 'Kill (SIGKILL)…', icon: 'zap', danger: true, disabled: busy, action: () => onaction(target, 'kill') },
        { separator: true },
      );
    }
    items.push({ label: 'Remove container…', icon: 'trash', danger: true, disabled: busy, action: () => onaction(target, 'remove') });
    ctxMenu.show(e, items);
  }
</script>

<section class="ct-detail" aria-label={`Container ${container.name}`} data-testid="container-detail">
  <div class="ct-detail-head">
    <div class="ct-detail-title-wrap">
      <div class="ct-detail-title-row">
        <h2 class="ct-detail-name" title={container.name}>{container.name}</h2>
        <Badge tone={stateBadge.tone} label={stateBadge.label} dot live={stateBadge.live} />
        {#if healthBadge}
          <Badge tone={healthBadge.tone} label={healthBadge.label} variant="outline" />
        {/if}
      </div>
      <div class="ct-detail-sub">
        <button
          type="button"
          class="ct-id-btn"
          dir="ltr"
          title="Copy container ID"
          onclick={() => void copyWithToast(container.id, 'container ID')}
        >
          {container.short_id}
          <Icon name="copy" size={12} />
        </button>
        <span class="ct-sub-sep" aria-hidden="true">·</span>
        <span class="ct-sub-image" dir="ltr" title={container.image}>{container.image}</span>
        {#if container.compose_project}
          <span class="ct-sub-sep" aria-hidden="true">·</span>
          <span>Stack {container.compose_project}</span>
        {/if}
      </div>
    </div>

    <div class="ct-detail-actions">
      {#if !diagnostic}
        {#if isPaused}
          <button type="button" class="btn small" disabled={busy} onclick={() => onaction(container, 'unpause')}>
            <Icon name="play" size={12} /> Resume
          </button>
        {:else if isRunning}
          <button type="button" class="btn small" disabled={busy} onclick={() => onaction(container, 'stop')}>
            <Icon name="stop" size={12} /> Stop
          </button>
        {:else}
          <button type="button" class="btn small" disabled={busy} onclick={() => onaction(container, 'start')}>
            <Icon name="play" size={12} /> Start
          </button>
        {/if}
      {/if}
      <button type="button" class="icon-btn" aria-label={diagnostic ? `Lifecycle actions for ${container.name}` : 'More container actions'} title={diagnostic ? `Lifecycle actions for ${container.name}` : 'More container actions'} aria-haspopup="menu" data-testid="container-more" onclick={moreMenu}>
        <Icon name="more" size={14} />
      </button>
    </div>
  </div>

  <Tabs
    label="Container details"
    idBase="ct-detail"
    tabs={DETAIL_TABS}
    value={tab}
    onchange={ontabchange}
  />

  <div
    class="ct-detail-panel"
    role="tabpanel"
    id="ct-detail-panel-{tab}"
    aria-labelledby="ct-detail-tab-{tab}"
  >
    {#if tab === 'overview'}
      <ContainerOverviewTab
        {container}
        {detail}
        {loading}
        {error}
        {revealingSecret}
        {revealedKeys}
        {revealedValues}
        onretry={() => void loadDetail()}
        ontogglesecret={(key) => void toggleSecret(key)}
        onhideallsecrets={clearRevealedSecrets}
      />
    {:else if tab === 'logs'}
      {#key container.id}
        <LazyMount
          lazy={ContainerLogsTab}
          what="container logs"
          variant="panel"
          props={{
            contextKey,
            containerId: container.id,
            containerName: container.name,
            running: isRunning,
          }}
        />
      {/key}
    {:else if tab === 'terminal'}
      <LazyMount
        lazy={ContainerTerminalTab}
        what="container terminal"
        variant="panel"
        props={{
          containerId: container.id,
          containerName: container.name,
          running: isRunning,
          dockerCliAvailable,
        }}
      />
    {:else if tab === 'stats'}
      {#key container.id}
        <LazyMount
          lazy={ContainerStatsTab}
          what="container stats"
          variant="panel"
          props={{ contextKey, containerId: container.id, containerName: container.name, running: isRunning }}
        />
      {/key}
    {/if}
  </div>
</section>

<style>
  .ct-detail {
    flex: 1;
    min-inline-size: 0;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg);
  }
  .ct-detail-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 12px;
    padding: 12px 16px 10px;
    flex-shrink: 0;
  }
  .ct-detail-title-wrap {
    min-inline-size: 0;
    flex: 1 1 240px;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .ct-detail-title-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 8px;
    min-inline-size: 0;
  }
  .ct-detail-name {
    margin: 0;
    font-size: var(--fs-l);
    font-weight: 600;
    letter-spacing: -0.01em;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .ct-detail-sub {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .ct-id-btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 0 4px;
    border: 0;
    border-radius: var(--radius-s);
    background: transparent;
    color: var(--text-dim);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .ct-id-btn:hover {
    color: var(--text);
    background: var(--hover);
  }
  .ct-sub-image {
    font-family: var(--font-mono);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-inline-size: 320px;
  }
  .ct-sub-sep {
    opacity: 0.6;
  }
  .ct-detail-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-shrink: 0;
  }
  .ct-detail-panel {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
    overflow: hidden;
  }
</style>
