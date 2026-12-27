<script lang="ts">
  import { isImeComposing } from '../../../lib/safeNum';
  import { safeJsonParse } from '../../../lib/safeJson';
  // Live Simulator / Emulator Mirror & Control Stage inside Otto Browser.
  // Streams frames over `WS /ws/simulators/{id}/stream` (binary envelope via
  // `decodeSimFrame`), routes capability-gated tap/swipe/text/key/rotate/
  // appearance/open-URL actions, and offers a collapsible live log tail.
  import { onDestroy, tick, untrack } from 'svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { downloadBlobUrl } from '../../../lib/downloadBlob';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import { simulatorsApi } from '../../../lib/api/simulators';
  import { openSimFrameStream, type SimFrameStreamHandle } from '../../../lib/simulators/simFrameStream';
  import type {
    SimAppearance,
    SimDevice,
    SimLogServerMsg,
    SimOrientation,
    SimStreamClientMsg,
  } from '../../../lib/api/types';
  import { drawContainBitmap } from '../live/canvasDraw';
  import { watchOnScreen } from '../live/liveHelpers';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { buildSimMoreMenuItems, isSwipeGesture, mapStageKeyToInput } from '../../../lib/simulators/simStageControls';
  import { clientToSimNormalized, simDeviceSubtitle, simStateLabel } from './simGeometry';
  import SimulatorLogsDrawer, { type SimLogEntry } from './SimulatorLogsDrawer.svelte';

  interface Props {
    device: SimDevice;
    /** Current browser tab URL for 1-click "Open current URL in simulator". */
    currentUrl?: string;
    /** Whether shown side-by-side with the web browser (split mode). */
    split?: boolean;
    ontogglesplit?: () => void;
    ondevicechange?: (d: SimDevice) => void;
    onclose: () => void;
  }

  let {
    device,
    currentUrl = '',
    split = false,
    ontogglesplit,
    ondevicechange,
    onclose,
  }: Props = $props();

  let liveDevice = $state.raw<SimDevice | null>(null);
  const pageActive = usePageActive();
  const dev = $derived(liveDevice ?? device);
  const activeDeviceId = $derived(dev.id);
  const booted = $derived(dev.state === 'booted');
  const caps = $derived(dev.capabilities);
  const canStreamLogs = $derived(dev.capabilities.logs);

  const MAX_LOG_ENTRIES = 300;

  let canvasEl = $state<HTMLCanvasElement | null>(null);
  let box = $state({ width: 0, height: 0 });
  let imageSize = $state({ width: 0, height: 0 });
  let streamState = $state<'idle' | 'connecting' | 'live' | 'error'>('idle');
  let streamError = $state('');
  let canDrive = $state(true);
  let fps = $state(5);
  let busy = $state(false);
  let alive = true;
  onDestroy(() => { alive = false; });
  let showTextBar = $state(false);
  let textInput = $state('');
  let textInputEl = $state<HTMLInputElement | null>(null);
  let showLogs = $state(false);
  let logs = $state.raw<SimLogEntry[]>([]);
  let logStatus = $state<'idle' | 'connecting' | 'live' | 'disconnected' | 'error'>('idle');
  let logError = $state('');
  let logRetrySeq = $state(0);

  const streamLive = $derived(streamState === 'live');
  const streamStale = $derived(imageSize.width > 0 && streamState !== 'live');

  $effect(() => {
    if (!showTextBar) return;
    void tick().then(() => textInputEl?.focus({ preventScroll: true }));
  });

  let streamHandle: SimFrameStreamHandle | null = null;
  let logSock: WebSocket | null = null;
  let pendingLogs: SimLogEntry[] = [];
  let pendingLogHead = 0;
  let logFlushRaf: number | null = null;
  let bitmap: ImageBitmap | null = null;
  let pendingFrame: { blob: Blob; seq: number; gen: number } | null = null;
  let decoding = false;
  let gen = 0;
  let logSeq = 0;
  /** Hidden tab / off-screen stage: frames are held, not decoded or acked. */
  let paused = false;

  let pointerStart: { clientX: number; clientY: number; norm: { x: number; y: number }; t: number } | null = null;

  function sendStream(msg: SimStreamClientMsg): boolean {
    return streamHandle?.send(msg) ?? false;
  }

  function draw(): void {
    drawContainBitmap(canvasEl, bitmap, box);
  }

  async function pump(): Promise<void> {
    decoding = true;
    while (pendingFrame && !paused) { // hidden: hold the latest frame un-acked until shown
      const f = pendingFrame;
      pendingFrame = null;
      if (f.gen !== gen) continue;
      try {
        const bmp = await createImageBitmap(f.blob);
        if (f.gen !== gen) {
          bmp.close();
          continue;
        }
        bitmap?.close();
        bitmap = bmp;
        if (imageSize.width !== bmp.width || imageSize.height !== bmp.height) {
          imageSize = { width: bmp.width, height: bmp.height };
        }
        draw();
        // Input re-enables only once a frame of THIS connection is on screen.
        if (streamState !== 'live') streamState = 'live';
      } catch {
        /* skip corrupt frame */
      }
      if (f.gen === gen) streamHandle?.ack(f.seq);
    }
    decoding = false;
  }

  function disconnectStream(): void {
    gen++;
    pointerStart = null;
    pendingFrame = null;
    const h = streamHandle;
    streamHandle = null;
    h?.close();
    streamState = 'idle';
  }

  function connectStream(id: string): void {
    disconnectStream();
    const mine = ++gen;
    streamState = 'connecting';
    streamError = '';
    streamHandle = openSimFrameStream(
      id,
      { fps, format: 'jpeg', autoAck: false },
      {
        onHello: (d, drive) => {
          if (mine !== gen) return;
          liveDevice = d;
          canDrive = drive;
          ondevicechange?.(d);
        },
        onState: (d) => {
          if (mine !== gen) return;
          liveDevice = d;
          ondevicechange?.(d);
        },
        onFrame: (blob, header) => {
          if (mine !== gen) return;
          streamError = '';
          pendingFrame = { blob, seq: header.seq, gen: mine };
          if (!decoding) void pump();
        },
        onError: (msg) => {
          if (mine !== gen) return;
          streamError = msg;
          streamState = 'error';
        },
        onClosed: (reason) => {
          if (mine !== gen) return;
          disconnectStream();
          streamError = reason;
        },
        onClose: () => {
          if (mine !== gen) return;
          const failed = streamState === 'error';
          disconnectStream(); // Also invalidate any frame still decoding.
          if (failed) streamState = 'error';
        },
      },
    );
  }

  // Sync device prop changes and open stream when booted.
  // Keyed strictly on derived id + booted state so parent prop refreshes on
  // `ondevicechange` (e.g. hello/state frames) don't tear down the live WS.
  const deviceId = $derived(device.id);
  const propBooted = $derived(device.state === 'booted');
  $effect(() => {
    void deviceId;
    clearLogs();
    textInput = '';
    showTextBar = false;
  });
  $effect(() => {
    const id = deviceId;
    const isBooted = propBooted;
    untrack(() => {
      liveDevice = device;
      imageSize = { width: 0, height: 0 };
      bitmap?.close();
      bitmap = null;
      if (isBooted && device.capabilities.stream) {
        connectStream(id);
      } else {
        disconnectStream();
      }
    });
    return () => {
      disconnectStream();
      bitmap?.close();
      bitmap = null;
    };
  });

  // Observe the canvas itself (not the padded outer stage) so `box` and pointer
  // mapping share the exact drawn rectangle without inset drift; coalesce
  // redraws to at most once per animation frame.
  $effect(() => {
    const c = canvasEl;
    if (!c) return;
    let rafId = 0;
    const sync = (): void => {
      if (rafId) return;
      rafId = requestAnimationFrame(() => {
        rafId = 0;
        const r = c.getBoundingClientRect();
        if (r.width === box.width && r.height === box.height) return;
        box = { width: r.width, height: r.height };
        draw();
      });
    };
    const ro = new ResizeObserver(sync);
    ro.observe(c);
    sync();
    return () => {
      if (rafId) cancelAnimationFrame(rafId);
      ro.disconnect();
    };
  });

  // Off-screen (hidden tab, scrolled away, kept-alive hidden panel): stop decoding/acking.
  let surfaceOnScreen = $state(true);
  $effect(() => {
    const c = canvasEl;
    if (!c) return;
    return watchOnScreen(c, (on) => { surfaceOnScreen = on; });
  });
  $effect(() => {
    const visible = surfaceOnScreen && pageActive();
    paused = !visible;
    if (visible && !decoding) untrack(() => void pump());
  });

  function flushPendingLogs(): void {
    logFlushRaf = null;
    if (pendingLogHead >= pendingLogs.length) return;
    const batch = pendingLogHead > 0 ? pendingLogs.slice(pendingLogHead) : pendingLogs;
    pendingLogs = [];
    pendingLogHead = 0;
    const total = logs.length + batch.length;
    logs =
      total > MAX_LOG_ENTRIES
        ? [...logs.slice(Math.max(0, total - MAX_LOG_ENTRIES)), ...batch].slice(-MAX_LOG_ENTRIES)
        : [...logs, ...batch];
  }

  function cancelPendingLogs(): void {
    if (logFlushRaf !== null) {
      cancelAnimationFrame(logFlushRaf);
      logFlushRaf = null;
    }
    pendingLogs = [];
    pendingLogHead = 0;
  }

  function clearLogs(): void {
    cancelPendingLogs();
    logs = [];
  }

  // Optional live logs WebSocket. Keyed strictly on primitive id/capability
  // flags + explicit retry counter so rotate/appearance/state updates don't
  // reconnect and duplicate backlog (Codex UX #122).
  $effect(() => {
    const id = activeDeviceId;
    const want = showLogs && booted && canStreamLogs;
    const _retry = logRetrySeq;
    void _retry;
    if (!want) {
      cancelPendingLogs();
      logSock?.close(1000);
      logSock = null;
      logStatus = 'idle';
      logError = '';
      return;
    }
    logStatus = 'connecting';
    logError = '';
    let closedByCleanup = false;
    const ws = simulatorsApi.openLogsSocket(id);
    logSock = ws;
    ws.onopen = () => {
      if (logSock !== ws) return;
      logStatus = 'live';
      logError = '';
    };
    ws.onmessage = (ev) => {
      if (typeof ev.data !== 'string' || logSock !== ws) return;
      try {
        const msg = safeJsonParse<SimLogServerMsg | null>(typeof ev.data === 'string' ? ev.data : null, null); if (!msg) return;
        if (msg.type === 'log') {
          pendingLogs.push({ ...msg, id: ++logSeq });
          // rAF doesn't run while hidden: O(1) amortized ring trim at the drawer's limit.
          if (pendingLogs.length - pendingLogHead > MAX_LOG_ENTRIES) {
            pendingLogHead++;
            if (pendingLogHead >= MAX_LOG_ENTRIES) {
              pendingLogs = pendingLogs.slice(pendingLogHead);
              pendingLogHead = 0;
            }
          }
          if (logFlushRaf === null) {
            logFlushRaf = requestAnimationFrame(flushPendingLogs);
          }
        } else if (msg.type === 'error') {
          logError = msg.message || 'Log stream error';
          logStatus = 'error';
        } else if (msg.type === 'status') {
          if (msg.state === 'ended' || msg.state === 'closed' || msg.state === 'disconnected') {
            logError = msg.detail || 'Log stream closed';
            logStatus = 'disconnected';
          } else if (msg.state === 'streaming' || msg.state === 'live') {
            logStatus = 'live';
            logError = '';
          }
        }
      } catch {
        /* ignore */
      }
    };
    ws.onerror = () => {
      if (closedByCleanup || logSock !== ws) return;
      if (!logError) logError = 'Couldn’t connect to device logs.';
      logStatus = 'error';
    };
    ws.onclose = () => {
      if (closedByCleanup || logSock !== ws) return;
      logSock = null;
      if (logStatus !== 'error') {
        logStatus = 'disconnected';
      }
    };
    return () => {
      closedByCleanup = true;
      cancelPendingLogs();
      ws.close(1000);
      if (logSock === ws) logSock = null;
    };
  });

  // Pointer → tap / swipe on canvas; focus canvas so direct keyboard typing
  // works immediately. Paused while disconnected so stale frames never accept
  // blind taps (Codex UX #121).
  function onPointerDown(e: PointerEvent): void {
    canvasEl?.focus({ preventScroll: true });
    if (!booted || !canDrive || !streamLive || (!caps.tap && !caps.swipe) || !canvasEl || imageSize.width <= 0) return;
    const r = canvasEl.getBoundingClientRect();
    const norm = clientToSimNormalized(
      { x: e.clientX, y: e.clientY },
      { left: r.left, top: r.top, width: r.width, height: r.height },
      imageSize,
    );
    if (!norm) return;
    pointerStart = { clientX: e.clientX, clientY: e.clientY, norm, t: performance.now() };
    canvasEl.setPointerCapture(e.pointerId);
  }

  function onPointerUp(e: PointerEvent): void {
    if (!pointerStart || !canvasEl || imageSize.width <= 0) return;
    const start = pointerStart;
    pointerStart = null;
    if (!streamLive) return;
    const r = canvasEl.getBoundingClientRect();
    const endNorm = clientToSimNormalized(
      { x: e.clientX, y: e.clientY },
      { left: r.left, top: r.top, width: r.width, height: r.height },
      imageSize,
    );
    if (!endNorm) return;
    if (caps.swipe && isSwipeGesture({ x: start.clientX, y: start.clientY }, { x: e.clientX, y: e.clientY })) {
      const dur = Math.max(80, Math.min(1500, Math.round(performance.now() - start.t)));
      sendStream({ type: 'swipe', x1: start.norm.x, y1: start.norm.y, x2: endNorm.x, y2: endNorm.y, duration_ms: dur, normalized: true });
    } else if (caps.tap) {
      sendStream({ type: 'tap', x: endNorm.x, y: endNorm.y, normalized: true });
    }
  }

  function onStageKeyDown(e: KeyboardEvent): void {
    if (!booted || !canDrive || !streamLive) return;
    const req = mapStageKeyToInput(dev, e);
    if (!req) return;
    e.preventDefault();
    e.stopPropagation();
    sendStream(req);
  }

  async function doBoot(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      // The parent's device prop flips to booted, so the stream effect connects.
      const id = dev.id;
      const updated = await simulatorsApi.boot(id, { wait: true });
      if (!alive || deviceId !== id) return;
      liveDevice = updated;
      ondevicechange?.(updated);
      toasts.success('Simulator ready', updated.name);
    } catch (e) {
      toastError('Couldn’t boot simulator', e);
    } finally {
      busy = false;
    }
  }

  async function doRestart(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      const id = dev.id;
      const updated = await simulatorsApi.restart(id, { wait: true });
      if (!alive || deviceId !== id) return;
      disconnectStream(); // only now: a failed restart keeps the still-running device's stream
      logRetrySeq++;
      liveDevice = updated;
      ondevicechange?.(updated);
      if (updated.state === 'booted' && updated.capabilities.stream) connectStream(updated.id);
      toasts.success('Simulator restarted', updated.name);
    } catch (e) {
      toastError('Couldn’t restart simulator', e);
    } finally {
      busy = false;
    }
  }

  async function doPopOutNative(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      const { id, platform } = dev;
      const updated = platform === 'ios'
        ? await simulatorsApi.boot(id, { wait: false, open_gui: true })
        : await simulatorsApi.restart(id, { wait: true, headless: false });
      if (!alive || deviceId !== id) return;
      if (platform === 'android') {
        disconnectStream();
        logRetrySeq++;
      }
      liveDevice = updated;
      ondevicechange?.(updated);
      if (updated.state === 'booted' && updated.capabilities.stream && streamState !== 'live') connectStream(updated.id);
      toasts.info('Opened native window', updated.name);
    } catch (e) {
      toastError('Couldn’t open native window', e);
    } finally {
      busy = false;
    }
  }

  function openMoreMenu(e: MouseEvent): void {
    ctxMenu.show(
      e,
      buildSimMoreMenuItems({
        dev,
        booted,
        busy,
        fps,
        split,
        showTextBar,
        showLogs,
        hasSplitToggle: Boolean(ontogglesplit),
        onToggleTextBar: () => (showTextBar = !showTextBar),
        onScreenshot: () => void doScreenshot(),
        onToggleLogs: () => (showLogs = !showLogs),
        onToggleSplit: () => ontogglesplit?.(),
        onSetFps: (next) => {
          fps = next;
          if (streamState === 'live') sendStream({ type: 'set_fps', fps: next });
        },
        onRestart: () => void doRestart(),
        onPopOutNative: () => void doPopOutNative(),
        onShutdown: () => void doShutdown(),
      }),
    );
  }

  async function doShutdown(): Promise<void> {
    if (busy) return;
    busy = true;
    try {
      const id = dev.id;
      const updated = await simulatorsApi.shutdown(id);
      if (!alive || deviceId !== id) return;
      liveDevice = updated;
      ondevicechange?.(updated);
      disconnectStream();
      toasts.info('Simulator shut down', updated.name);
    } catch (e) {
      toastError('Couldn’t shut down simulator', e);
    } finally {
      busy = false;
    }
  }

  async function doOpenCurrentUrl(): Promise<void> {
    if (!currentUrl || busy) return;
    busy = true;
    try {
      const resp = await simulatorsApi.openUrl(dev.id, { url: currentUrl, auto_forward_localhost: true });
      const fwd = resp.forwarded_ports.length > 0 ? ` (forwarded port ${resp.forwarded_ports.join(', ')})` : '';
      toasts.success('Opened on simulator', `${dev.name}${fwd}`);
    } catch (e) {
      toastError('Couldn’t open URL on simulator', e);
    } finally {
      busy = false;
    }
  }

  async function doRotate(): Promise<void> {
    const next: Exclude<SimOrientation, 'unknown'> = dev.orientation === 'landscape' ? 'portrait' : 'landscape';
    try {
      const id = dev.id;
      await simulatorsApi.setOrientation(id, { orientation: next });
      if (!alive || deviceId !== id) return;
      liveDevice = { ...dev, orientation: next };
      if (streamState === 'live') sendStream({ type: 'snapshot' });
    } catch (e) {
      toastError('Couldn’t rotate simulator', e);
    }
  }

  async function doToggleAppearance(): Promise<void> {
    const next: SimAppearance = dev.appearance === 'dark' ? 'light' : 'dark';
    try {
      const id = dev.id;
      await simulatorsApi.setAppearance(id, { appearance: next });
      if (!alive || deviceId !== id) return;
      liveDevice = { ...dev, appearance: next };
      if (streamState === 'live') sendStream({ type: 'snapshot' });
    } catch (e) {
      toastError('Couldn’t toggle appearance', e);
    }
  }

  async function doSendKey(key: string): Promise<void> {
    try {
      if (streamState === 'live') {
        if (!sendStream({ type: 'key_event', key })) throw new Error('Reconnect to the simulator and try again.');
      } else await simulatorsApi.input(dev.id, { type: 'key_event', key });
    } catch (e) {
      toastError('Couldn’t send key', e);
    }
  }

  async function doSendText(): Promise<void> {
    // Codex UX #123: preserve exact whitespace (leading/trailing/space-only)
    // so typing spaces or indented strings into simulator inputs works faithfully.
    if (textInput.length === 0) return;
    const t = textInput;
    try {
      const id = dev.id;
      if (streamState === 'live') {
        if (!sendStream({ type: 'text', text: t })) throw new Error('Reconnect to the simulator and try again.');
      } else await simulatorsApi.input(id, { type: 'text', text: t });
      if (alive && deviceId === id && textInput === t) textInput = '';
    } catch (e) {
      toastError('Couldn’t type text', e);
    }
  }

  async function doScreenshot(): Promise<void> {
    try {
      const { id, name } = dev;
      const blobUrl = await simulatorsApi.screenshotBlobUrl(id, 'png');
      const saved = await downloadBlobUrl(
        blobUrl,
        `otto-sim-${name.toLowerCase().replace(/[^a-z0-9]+/g, '-')}-${Date.now()}.png`,
      );
      if (saved) toasts.success('Simulator screenshot saved', name);
    } catch (e) {
      toastError('Couldn’t capture simulator screenshot', e);
    }
  }
</script>

<section class="simv" class:split aria-label="Simulator mirror: {dev.name}">
  <header class="simv-bar scroll-thin">
    <div class="simv-id">
      <span class="simv-dot" class:on={booted} aria-hidden="true"></span>
      <span class="simv-name" title={dev.name}>{dev.name}</span>
      <span class="simv-sub">{simDeviceSubtitle(dev)}</span>
    </div>

    <div class="simv-actions">
      {#if booted && currentUrl && caps.open_url}
        <button class="btn small primary" onclick={() => void doOpenCurrentUrl()} disabled={busy} title="Open active browser URL in this simulator">
          <Icon name="external" size={12} /> Open URL
        </button>
      {/if}
      {#if booted && caps.rotate}
        <button class="icon-btn simv-icon" onclick={() => void doRotate()} aria-label="Rotate simulator" title="Rotate Portrait / Landscape">
          <Icon name="swap" size={13} />
        </button>
      {/if}
      {#if booted && caps.appearance}
        <button class="icon-btn simv-icon" onclick={() => void doToggleAppearance()} aria-label="Toggle light or dark mode" title="Toggle Light / Dark appearance">
          <Icon name="palette" size={13} />
        </button>
      {/if}
      {#if booted && caps.key_event}
        {#if dev.platform === 'android'}
          <button class="icon-btn simv-icon" onclick={() => void doSendKey('BACK')} aria-label="Simulator back" title="Back button">
            <Icon name="chevronLeft" size={13} />
          </button>
        {/if}
        <button class="icon-btn simv-icon" onclick={() => void doSendKey('HOME')} aria-label="Simulator home" title="Home button">
          <Icon name="home" size={13} />
        </button>
      {/if}
      <button
        class="icon-btn simv-icon"
        onclick={openMoreMenu}
        aria-label="More simulator actions"
        title="More simulator actions (text, logs, screenshot, FPS, pop out, shut down)"
      >
        <Icon name="more" size={13} />
      </button>
      <button class="icon-btn simv-icon" onclick={onclose} aria-label="Close simulator view" title="Close simulator view">
        <Icon name="x" size={13} />
      </button>
    </div>
  </header>

  {#if showTextBar && booted && caps.text}
    <div class="simv-textbar">
      <input
        class="simv-input"
        type="text"
        dir="auto"
        bind:this={textInputEl}
        bind:value={textInput}
        placeholder="Type text to send to {dev.name}…"
        aria-label="Text to send to simulator"
        onkeydown={(e) => {
          if (e.key === 'Enter' && !isImeComposing(e)) {
            e.preventDefault();
            void doSendText();
          } else if (e.key === 'Escape') {
            e.preventDefault();
            showTextBar = false;
            canvasEl?.focus({ preventScroll: true });
          }
        }}
      />
      <button class="btn small primary" onclick={() => void doSendText()} disabled={textInput.length === 0}>Send</button>
      <button
        class="icon-btn simv-icon"
        onclick={() => { showTextBar = false; canvasEl?.focus({ preventScroll: true }); }}
        aria-label="Close text input"
        title="Close text input (Esc)"
      >
        <Icon name="x" size={12} />
      </button>
    </div>
  {/if}

  <div
    class="simv-stage"
    class:interactive={booted && canDrive && streamLive && (caps.tap || caps.swipe)}
    class:stale={streamStale}
  >
    {#if !booted}
      <div class="simv-center">
        <Icon name="phone" size={24} />
        <p class="simv-msg">{dev.name} is {simStateLabel(dev.state).toLowerCase()}.</p>
        {#if caps.boot}
          <button class="btn primary" onclick={() => void doBoot()} disabled={busy}>
            <Icon name="play" size={13} /> {busy ? 'Booting…' : 'Boot simulator'}
          </button>
        {/if}
      </div>
    {:else}
      <!-- Focusable stage: pointer taps/swipes and typed keys go to the device (Tab still leaves). -->
      <canvas
        bind:this={canvasEl}
        tabindex="0"
        aria-label="{dev.name} live screen"
        onpointerdown={onPointerDown}
        onpointerup={onPointerUp}
        onkeydown={onStageKeyDown}
      ></canvas>
      {#if imageSize.width === 0}
        <div class="simv-center">
          <Icon name="phone" size={24} />
          <p class="simv-msg">
            {streamState === 'error' ? (streamError || 'Couldn’t connect to simulator stream.') : 'Waiting for simulator screen…'}
          </p>
          {#if streamState === 'error' || streamState === 'idle'}
            <button class="btn small" onclick={() => connectStream(dev.id)}>
              <Icon name="refresh" size={12} /> Reconnect
            </button>
          {/if}
        </div>
      {:else if streamStale}
        <!-- Codex UX #121: retain last frame under a stale overlay + Reconnect button, pausing touch input. -->
        <div
          class="simv-stale-banner"
          use:announceShown={streamState === 'connecting' ? 'Reconnecting to simulator stream…' : (streamError || 'Stream disconnected. Input paused.')}
        >
          <Icon name="warning" size={13} />
          <span class="simv-stale-text">
            {streamState === 'connecting' ? 'Reconnecting to simulator stream…' : (streamError || 'Stream disconnected. Input paused.')}
          </span>
          {#if streamState !== 'connecting'}
            <button class="btn small primary" onclick={() => connectStream(dev.id)}>
              <Icon name="refresh" size={12} /> Reconnect
            </button>
          {/if}
        </div>
      {/if}
      {#if !caps.tap && dev.platform === 'ios'}
        <div class="simv-hint">View-only mirror (interact in Simulator.app, or install idb for direct taps)</div>
      {/if}
    {/if}
  </div>

  {#if showLogs && booted}
    <SimulatorLogsDrawer
      deviceName={dev.name}
      {logs}
      status={logStatus}
      error={logError}
      onretry={() => (logRetrySeq += 1)}
      onclear={clearLogs}
    />
  {/if}
</section>

<style>
  .simv { flex: 1; min-width: 0; min-height: 0; display: flex; flex-direction: column; background: var(--surface-2); color: var(--text); }
  .simv.split { border-inline-start: 1px solid var(--border); max-width: 48%; }
  .simv-bar { display: flex; align-items: center; justify-content: space-between; gap: 8px; padding: 6px 10px; border-bottom: 1px solid var(--border); background: var(--surface); overflow-x: auto; flex: none; min-width: 0; }
  .simv-id { display: flex; align-items: center; gap: 6px; min-width: 0; flex-shrink: 1; }
  .simv-dot { width: 7px; height: 7px; border-radius: 50%; background: var(--text-dim); flex-shrink: 0; }
  .simv-dot.on { background: var(--success); }
  .simv-name { font-size: var(--fs-s); font-weight: 600; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .simv-sub { font-size: var(--fs-xs); color: var(--text-dim); white-space: nowrap; }
  .simv-actions { display: flex; align-items: center; gap: 4px; flex-shrink: 0; }
  .simv-icon { width: 26px; height: 26px; }
  @media (pointer: coarse) { .simv-icon { min-width: var(--hit-min); min-height: var(--hit-min); } }
  .simv-textbar { display: flex; align-items: center; gap: 6px; padding: 6px 10px; border-bottom: 1px solid var(--border); background: var(--surface); }
  .simv-input { flex: 1; min-width: 0; height: 28px; padding: 0 8px; border: 1px solid var(--control-border); border-radius: var(--radius-s); background: var(--bg); color: var(--text); font: inherit; font-size: var(--fs-s); }
  .simv-input:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 1px; }
  .simv-stage { position: relative; flex: 1; min-width: 0; min-height: 0; overflow: hidden; padding: 12px; touch-action: none; user-select: none; }
  .simv-stage.interactive { cursor: pointer; }
  .simv-stage canvas:focus-visible { outline: 2px solid var(--accent-text); outline-offset: 2px; }
  .simv-stage canvas { position: absolute; inset: 10px; width: calc(100% - 20px); height: calc(100% - 20px); display: block; transition: opacity var(--dur-fast) ease-out, filter var(--dur-fast) ease-out; }
  .simv-stage.stale canvas { opacity: 0.5; filter: grayscale(0.5); pointer-events: none; }
  .simv-stale-banner { position: absolute; inset-inline: 12px; inset-block-start: 12px; display: flex; align-items: center; gap: 8px; padding: 6px 10px; border: 1px solid color-mix(in srgb, var(--warning) 40%, transparent); border-radius: var(--radius-m); background: var(--surface); color: var(--text); font-size: var(--fs-xs); box-shadow: var(--shadow-card); }
  .simv-stale-banner > :global(svg) { color: var(--warning); flex: none; }
  .simv-stale-text { flex: 1; min-width: 0; }
  .simv-center { position: absolute; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: 10px; padding: 16px; text-align: center; color: var(--text-dim); }
  .simv-msg { margin: 0; font-size: var(--fs-s); max-width: 36ch; }
  .simv-hint { position: absolute; inset-inline: 12px; bottom: 8px; margin-inline: auto; width: fit-content; max-width: calc(100% - 24px); padding: 2px 10px; border-radius: 999px; border: 1px solid var(--border); background: var(--surface); color: var(--text-dim); font-size: var(--fs-xs); text-align: center; pointer-events: none; }
  @media (prefers-reduced-motion: reduce) { .simv-stage canvas { transition: none; } }
  @media (max-width: 640px) { .simv.split { max-width: none; border-inline-start: none; border-top: 1px solid var(--border); } .simv-sub { display: none; } }
</style>
