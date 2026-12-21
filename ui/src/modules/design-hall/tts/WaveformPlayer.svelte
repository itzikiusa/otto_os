<script lang="ts">
  // Interactive Web Audio waveform player + scrubber for TTS clips.
  // Reads theme colours from CSS custom properties at draw time so light,
  // dark, Pro Dark, Warm and custom accent schemes stay token-consistent.
  import { onDestroy } from 'svelte';
  import { createDimensionGuard, createRafCoalescer } from '../../../lib/rafCoalesce';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { formatDurationMs } from './ttsPresets';
  import {
    downsampleMultichannelLoudnessPcm,
    type MouthCueCoverageReport,
    type SpokenWordTiming,
  } from './voiceQa';

  interface Props {
    src: string | null;
    title?: string;
    subtitle?: string;
    /** Optional non-destructive loudness match gain in dB (OT-34.21). Supports both
     *  positive boost and negative attenuation via a Web Audio GainNode. */
    gainDb?: number | null;
    matchedLufs?: number | null;
    /** Optional decoded-sample callback so parent Voice Studio can compute live LUFS. */
    onDecodedSamples?: (samples: Float32Array, durationSec: number) => void;
    /** Optional spoken word timings & viseme coverage report for gap highlighting (OT-34.22). */
    transcriptWords?: readonly SpokenWordTiming[];
    visemeCoverage?: MouthCueCoverageReport | null;
    onexport?: () => void;
    ondownload?: () => void;
  }
  let {
    src,
    title = 'Audio clip',
    subtitle = '',
    gainDb = null,
    matchedLufs = null,
    onDecodedSamples,
    transcriptWords = [],
    visemeCoverage = null,
    onexport,
    ondownload,
  }: Props = $props();

  let audioCtx: AudioContext | null = null;
  let sourceNode: MediaElementAudioSourceNode | null = null;
  let gainNode: GainNode | null = null;

  function ensureGainPipeline(a: HTMLAudioElement): GainNode | null {
    if (gainNode && audioCtx) return gainNode;
    try {
      const AudioCtx = window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
      if (!AudioCtx) return null;
      audioCtx = new AudioCtx();
      sourceNode = audioCtx.createMediaElementSource(a);
      gainNode = audioCtx.createGain();
      sourceNode.connect(gainNode);
      gainNode.connect(audioCtx.destination);
      return gainNode;
    } catch {
      return null;
    }
  }

  $effect(() => {
    const a = audioEl;
    if (!a) return;
    if (gainDb == null || !Number.isFinite(gainDb)) {
      if (gainNode) gainNode.gain.value = 1;
      a.volume = 1;
      return;
    }
    const clampedDb = Math.min(24, Math.max(-24, gainDb));
    const lin = Math.pow(10, clampedDb / 20);
    const node = ensureGainPipeline(a);
    if (node) {
      // Real Web Audio GainNode supports both positive boost (>1.0) and attenuation (<1.0).
      a.volume = 1;
      node.gain.value = lin;
    } else {
      a.volume = Math.min(1, Math.max(0.05, lin));
    }
  });

  const unmatchedByIndex = $derived.by(() => {
    const m = new Map<number, string>();
    if (visemeCoverage) {
      for (const u of visemeCoverage.unmatchedWords) m.set(u.index, u.reason);
    }
    return m;
  });

  let audioEl = $state<HTMLAudioElement | null>(null);
  let canvasEl = $state<HTMLCanvasElement | null>(null);
  let playing = $state(false);
  let loop = $state(false);
  let currentSec = $state(0);
  let durationSec = $state(0);
  let peaks = $state.raw<number[]>([]);
  let decoding = $state(false);
  let decodeError = $state<string | null>(null);
  let playbackError = $state<string | null>(null);
  let rafId = 0;
  let canvasVisible = true;
  let docVisible = typeof document === 'undefined' || !document.hidden;

  const PEAKS_CACHE_MAX = 32;
  const MAX_WAVEFORM_DECODE_BYTES = 16 * 1024 * 1024;
  // Module-level bounded peak cache shared across WaveformPlayer re-selections.
  const peaksCache = (globalThis as unknown as { __ottoWavePeaks?: Map<string, { peaks: number[]; durationSec: number; samples?: Float32Array }> }).__ottoWavePeaks ??= new Map();

  // Cached canvas layout, theme colours, and pre-rendered bar layers so 60Hz playhead
  // ticks only composite two cached layers instead of rebuilding 96 roundRect paths.
  let cachedW = 0;
  let cachedH = 0;
  let cachedDpr = 1;
  let cachedPlayedColor = '';
  let cachedRestColor = '';
  let restLayer: HTMLCanvasElement | null = null;
  let playedLayer: HTMLCanvasElement | null = null;
  let layersKey = '';

  function refreshCanvasMetrics(): void {
    const canvas = canvasEl;
    if (!canvas) return;
    const rect = canvas.getBoundingClientRect();
    cachedW = Math.max(1, Math.floor(rect.width));
    cachedH = Math.max(1, Math.floor(rect.height));
    cachedDpr = Math.min(window.devicePixelRatio || 1, 2);
    const style = getComputedStyle(canvas);
    cachedPlayedColor = style.getPropertyValue('--accent-solid').trim() || style.color;
    cachedRestColor = style.getPropertyValue('--border-strong').trim() || style.color;
    layersKey = '';
  }

  const progress = $derived(durationSec > 0 ? Math.min(1, Math.max(0, currentSec / durationSec)) : 0);

  // Decode audio peaks whenever `src` changes; abort any stale in-flight fetch.
  let decodeSeq = 0;
  let decodeCtl: AbortController | null = null;
  $effect(() => {
    const url = src;
    const my = ++decodeSeq;
    decodeCtl?.abort();
    decodeCtl = null;
    playing = false;
    cancelAnimationFrame(rafId);
    currentSec = 0;
    durationSec = 0;
    peaks = [];
    decodeError = null;
    playbackError = null;
    if (!url) {
      decoding = false;
      return;
    }
    const cached = peaksCache.get(url);
    if (cached) {
      peaksCache.delete(url);
      peaksCache.set(url, cached);
      peaks = cached.peaks;
      if (cached.durationSec > 0) durationSec = cached.durationSec;
      if (cached.samples) onDecodedSamples?.(cached.samples, cached.durationSec);
      decoding = false;
      return;
    }
    decoding = true;
    const ctl = (decodeCtl = new AbortController());
    void decodePeaks(url, my, ctl.signal);
    return () => {
      ctl.abort();
      if (decodeCtl === ctl) decodeCtl = null;
    };
  });

  async function decodePeaks(url: string, seq: number, signal: AbortSignal): Promise<void> {
    let ctx: AudioContext | null = null;
    try {
      const resp = await fetch(url, { signal });
      if (!resp.ok) throw new Error('Audio stream unavailable');
      const cl = Number(resp.headers.get('content-length') || 0);
      if (cl > MAX_WAVEFORM_DECODE_BYTES) {
        peaks = Array.from({ length: 64 }, (_, i) => 0.25 + 0.45 * Math.abs(Math.sin(i * 0.42)));
        return;
      }
      const buf = await resp.arrayBuffer();
      if (seq !== decodeSeq || signal.aborted) return;
      if (buf.byteLength > MAX_WAVEFORM_DECODE_BYTES) {
        peaks = Array.from({ length: 64 }, (_, i) => 0.25 + 0.45 * Math.abs(Math.sin(i * 0.42)));
        return;
      }
      const AudioCtx = window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext;
      ctx = new AudioCtx();
      const decoded = await ctx.decodeAudioData(buf);
      if (seq !== decodeSeq || signal.aborted) return;
      durationSec = decoded.duration;
      const numChannels = Math.max(1, decoded.numberOfChannels || 1);
      const channels: Float32Array[] = [];
      for (let c = 0; c < numChannels; c++) {
        channels.push(decoded.getChannelData(c));
      }
      // Downsample and interleave ALL channels (~16k frames max) for true multi-channel LUFS & peak comparison.
      const compactPcm = downsampleMultichannelLoudnessPcm(channels, 16_384);
      onDecodedSamples?.(compactPcm, decoded.duration);
      const ch0 = channels[0];
      const bars = 96;
      const step = Math.max(1, Math.floor(ch0.length / bars));
      const out: number[] = [];
      let max = 0.01;
      for (let i = 0; i < bars; i++) {
        let peak = 0;
        const start = i * step;
        const end = Math.min(ch0.length, start + step);
        for (let j = start; j < end; j++) {
          for (let c = 0; c < channels.length; c++) {
            const v = Math.abs(channels[c][j] ?? 0);
            if (v > peak) peak = v;
          }
        }
        out.push(peak);
        if (peak > max) max = peak;
      }
      const normalized = out.map((v) => Math.max(0.08, v / max));
      peaks = normalized;
      peaksCache.set(url, { peaks: normalized, durationSec: decoded.duration, samples: compactPcm });
      while (peaksCache.size > PEAKS_CACHE_MAX) {
        const oldest = peaksCache.keys().next().value;
        if (oldest !== undefined) peaksCache.delete(oldest);
      }
    } catch {
      if (seq === decodeSeq && !signal.aborted) {
        // Fallback flat waveform if codec isn't decodable by WebAudio (still playable by <audio>).
        peaks = Array.from({ length: 64 }, (_, i) => 0.25 + 0.45 * Math.abs(Math.sin(i * 0.42)));
        decodeError = null;
      }
    } finally {
      if (ctx) void ctx.close().catch(() => {});
      if (seq === decodeSeq) decoding = false;
    }
  }

  function renderBarLayer(color: string, srcPeaks: number[], w: number, h: number, dpr: number, target: HTMLCanvasElement | null): HTMLCanvasElement {
    const off = target ?? document.createElement('canvas');
    if (off.width !== w * dpr || off.height !== h * dpr) {
      off.width = w * dpr;
      off.height = h * dpr;
    }
    const ctx = off.getContext('2d');
    if (!ctx) return off;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    const gap = 2;
    const minBarW = 2;
    const maxFit = Math.max(1, Math.floor((w + gap) / (minBarW + gap)));
    const bars = Math.min(srcPeaks.length, maxFit);
    const barW = (w - gap * (bars - 1)) / bars;
    const midY = h / 2;
    ctx.fillStyle = color;
    for (let i = 0; i < bars; i++) {
      const start = Math.floor((i * srcPeaks.length) / bars);
      const end = Math.max(start + 1, Math.floor(((i + 1) * srcPeaks.length) / bars));
      let amp = 0;
      for (let j = start; j < end; j++) {
        if (srcPeaks[j] > amp) amp = srcPeaks[j];
      }
      const barH = Math.max(4, amp * (h - 10));
      const x = i * (barW + gap);
      ctx.beginPath();
      ctx.roundRect(x, midY - barH / 2, barW, barH, 2);
      ctx.fill();
    }
    return off;
  }

  function draw(): void {
    const canvas = canvasEl;
    if (!canvas || !canvasVisible || !docVisible) return;
    if (cachedW <= 0 || cachedH <= 0 || !cachedPlayedColor) refreshCanvasMetrics();
    const w = cachedW;
    const h = cachedH;
    const dpr = cachedDpr;
    if (w <= 0 || h <= 0) return;
    if (canvas.width !== w * dpr || canvas.height !== h * dpr) {
      canvas.width = w * dpr;
      canvas.height = h * dpr;
    }
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    const srcPeaks = peaks.length ? peaks : Array.from({ length: 64 }, () => 0.2);
    const nextKey = `${w}x${h}@${dpr}:${cachedPlayedColor}:${cachedRestColor}:${peaks.length ? srcPeaks.length : 'default'}:${peaks[0] ?? 0}:${peaks[peaks.length - 1] ?? 0}`;
    if (nextKey !== layersKey || !restLayer || !playedLayer) {
      restLayer = renderBarLayer(cachedRestColor, srcPeaks, w, h, dpr, restLayer);
      playedLayer = renderBarLayer(cachedPlayedColor, srcPeaks, w, h, dpr, playedLayer);
      layersKey = nextKey;
    }

    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.clearRect(0, 0, w, h);
    ctx.drawImage(restLayer, 0, 0, w, h);
    if (progress > 0) {
      const splitX = progress * w;
      ctx.save();
      ctx.beginPath();
      ctx.rect(0, 0, splitX, h);
      ctx.clip();
      ctx.drawImage(playedLayer, 0, 0, w, h);
      ctx.restore();
    }
  }

  $effect(() => {
    void peaks;
    void progress;
    draw();
  });

  $effect(() => {
    const el = canvasEl;
    if (!el) return;
    refreshCanvasMetrics();
    draw();
    const sizeChanged = createDimensionGuard();
    const scheduleDraw = createRafCoalescer(() => {
      if (!sizeChanged(el.clientWidth, el.clientHeight, window.devicePixelRatio || 1)) return;
      refreshCanvasMetrics();
      draw();
    });
    const ro = typeof ResizeObserver !== 'undefined' ? new ResizeObserver(scheduleDraw) : null;
    ro?.observe(el);
    const io =
      typeof IntersectionObserver !== 'undefined'
        ? new IntersectionObserver((entries) => {
            canvasVisible = entries.some((e) => e.isIntersecting);
            if (canvasVisible && docVisible) {
              draw();
              if (playing && !rafId) rafId = requestAnimationFrame(tickPlayhead);
            } else if (rafId) {
              cancelAnimationFrame(rafId);
              rafId = 0;
            }
          })
        : null;
    io?.observe(el);
    const onVis = () => {
      docVisible = !document.hidden;
      if (canvasVisible && docVisible) {
        draw();
        if (playing && !rafId) rafId = requestAnimationFrame(tickPlayhead);
      } else if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
    };
    document.addEventListener('visibilitychange', onVis);
    // Re-read CSS tokens if the document theme/accent changes.
    const mo =
      typeof MutationObserver !== 'undefined'
        ? new MutationObserver(() => {
            refreshCanvasMetrics();
            draw();
          })
        : null;
    mo?.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'class', 'style'] });
    return () => {
      scheduleDraw.cancel();
      ro?.disconnect();
      io?.disconnect();
      mo?.disconnect();
      document.removeEventListener('visibilitychange', onVis);
    };
  });

  function tickPlayhead(): void {
    rafId = 0;
    if (!canvasVisible || !docVisible) return;
    // Updating `currentSec` reactively drives `progress` → cached-layer draw() per frame.
    if (audioEl) currentSec = audioEl.currentTime;
    if (playing) rafId = requestAnimationFrame(tickPlayhead);
  }

  function startPlay(): void {
    const a = audioEl;
    if (!a || !src) return;
    playbackError = null;
    if (audioCtx && audioCtx.state === 'suspended') {
      void audioCtx.resume().catch(() => {});
    }
    void a.play().catch((err: unknown) => {
      if (err instanceof Error && err.name === 'AbortError') return;
      playing = false;
      playbackError = 'Couldn’t play this clip — try again or download the audio.';
    });
  }

  function togglePlay(): void {
    const a = audioEl;
    if (!a || !src) return;
    if (a.paused) startPlay();
    else a.pause();
  }

  function retryPlay(): void {
    const a = audioEl;
    if (!a || !src) return;
    playbackError = null;
    a.load();
    startPlay();
  }

  function seekToFrac(frac: number): void {
    const a = audioEl;
    if (!a || !durationSec) return;
    const clamped = Math.min(1, Math.max(0, frac));
    a.currentTime = clamped * durationSec;
    currentSec = a.currentTime;
  }

  function onWaveClick(e: MouseEvent): void {
    const el = canvasEl;
    if (!el) return;
    const r = el.getBoundingClientRect();
    if (r.width <= 0) return;
    seekToFrac((e.clientX - r.left) / r.width);
  }

  function onWaveKey(e: KeyboardEvent): void {
    if (e.key === ' ' || e.key === 'Enter') {
      e.preventDefault();
      togglePlay();
    } else if (e.key === 'ArrowRight') {
      e.preventDefault();
      seekToFrac(progress + 0.05);
    } else if (e.key === 'ArrowLeft') {
      e.preventDefault();
      seekToFrac(progress - 0.05);
    }
  }

  onDestroy(() => {
    decodeSeq++;
    decodeCtl?.abort();
    decodeCtl = null;
    cancelAnimationFrame(rafId);
    if (audioCtx) {
      void audioCtx.close().catch(() => {});
      audioCtx = null;
      sourceNode = null;
      gainNode = null;
    }
  });
</script>

<div class="wp" data-testid="tts-waveform-player">
  <div class="wp-head">
    <div class="wp-meta">
      <strong class="wp-title">{title}</strong>
      {#if subtitle}<span class="wp-sub">{subtitle}</span>{/if}
      {#if matchedLufs != null && gainDb != null}
        <span class="wp-lufs mono" data-testid="tts-matched-loudness">
          Matched {matchedLufs.toFixed(1)} LUFS ({gainDb >= 0 ? '+' : ''}{gainDb.toFixed(1)} dB)
        </span>
      {/if}
    </div>
    <div class="wp-actions">
      {#if ondownload}
        <button type="button" class="btn small" disabled={!src} onclick={ondownload}>
          <Icon name="download" size={12} /> Download
        </button>
      {/if}
      {#if onexport}
        <button type="button" class="btn small" disabled={!src} onclick={onexport} data-testid="tts-export-ws">
          <Icon name="folder" size={12} /> Export to Workspace…
        </button>
      {/if}
    </div>
  </div>

  <div class="wp-body">
    <button
      type="button"
      class="icon-btn play-btn"
      disabled={!src}
      onclick={togglePlay}
      aria-label={playing ? 'Pause audio' : 'Play audio'}
      title={playing ? 'Pause (Space)' : 'Play (Space)'}
      data-testid="tts-play-toggle"
    >
      <Icon name={playing ? 'pause' : 'play'} size={14} />
    </button>

    <div
      class="wave-wrap"
      role="slider"
      tabindex="0"
      aria-label="Audio scrubber"
      aria-valuemin={0}
      aria-valuemax={Math.round(durationSec * 1000)}
      aria-valuenow={Math.round(currentSec * 1000)}
      aria-valuetext={`${formatDurationMs(currentSec * 1000)} of ${formatDurationMs(durationSec * 1000)}`}
      onclick={onWaveClick}
      onkeydown={onWaveKey}
    >
      <canvas class="wave" bind:this={canvasEl}></canvas>
      {#if decoding}<span class="wave-note">Decoding…</span>{/if}
      {#if decodeError}<span class="wave-note err">{decodeError}</span>{/if}
    </div>

    <span class="time" aria-label="Playback time">
      {formatDurationMs(currentSec * 1000)} / {formatDurationMs(durationSec * 1000)}
    </span>

    <button
      type="button"
      class="icon-btn"
      class:on={loop}
      aria-pressed={loop}
      aria-label="Toggle audio loop"
      title="Loop playback"
      onclick={() => (loop = !loop)}
    >
      <Icon name="refresh" size={16} />
    </button>
  </div>

  {#if visemeCoverage && transcriptWords.length > 0}
    <div class="wp-visemes" data-testid="tts-viseme-coverage" aria-label="Mouth cue word coverage">
      <div class="wp-vis-head">
        <strong>Lip-sync coverage</strong>
        <span class="mono" class:warn-txt={visemeCoverage.unmatchedWords.length > 0}>
          {visemeCoverage.coveragePct}% ({visemeCoverage.matchedWords}/{visemeCoverage.totalWords} words)
        </span>
      </div>
      <div class="wp-words">
        {#each transcriptWords as w (w.index)}
          {@const missReason = unmatchedByIndex.get(w.index)}
          <button
            type="button"
            class="wp-word"
            class:missing={Boolean(missReason)}
            data-testid={missReason ? 'tts-viseme-missing-word' : 'tts-viseme-word'}
            title={missReason ? `${w.word} (${w.startSec}s–${w.endSec}s): ${missReason}` : `${w.word} (${w.startSec}s–${w.endSec}s) — mouth cue covered`}
            onclick={() => {
              if (audioEl) {
                audioEl.currentTime = w.startSec;
                currentSec = w.startSec;
              }
            }}
          >
            {w.word}
          </button>
        {/each}
      </div>
    </div>
  {/if}

  {#if playbackError}
    <div class="wp-err" data-testid="tts-playback-error">
      <LoadState what="audio playback" variant="compact" error={playbackError} empty onretry={retryPlay} />
      {#if ondownload}
        <button type="button" class="btn small" onclick={ondownload}>Download</button>
      {/if}
    </div>
  {/if}

  <audio
    bind:this={audioEl}
    src={src ?? undefined}
    {loop}
    onloadedmetadata={() => {
      if (audioEl && Number.isFinite(audioEl.duration)) durationSec = audioEl.duration;
      playbackError = null;
    }}
    onplay={() => {
      playbackError = null;
      playing = true;
      cancelAnimationFrame(rafId);
      if (canvasVisible && docVisible) rafId = requestAnimationFrame(tickPlayhead);
    }}
    onpause={() => {
      playing = false;
      cancelAnimationFrame(rafId);
      rafId = 0;
      if (audioEl) currentSec = audioEl.currentTime;
    }}
    onended={() => {
      playing = false;
      cancelAnimationFrame(rafId);
      rafId = 0;
      currentSec = 0;
    }}
    onerror={() => {
      playing = false;
      cancelAnimationFrame(rafId);
      rafId = 0;
      if (src) playbackError = 'Audio playback failed — try again or download the clip.';
    }}
  ></audio>
</div>

<style>
  .wp {
    display: flex;
    flex-direction: column;
    gap: 10px;
    padding: 12px 14px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
  }
  .wp-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }
  .wp-meta {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-inline-size: 0;
  }
  .wp-title {
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .wp-sub {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .wp-lufs {
    display: inline-flex;
    align-items: center;
    padding-block: 2px;
    padding-inline: 6px;
    border-radius: var(--radius-s);
    background: var(--info-soft);
    color: var(--info);
    font-size: var(--fs-xs);
  }
  .wp-actions {
    display: flex;
    align-items: center;
    gap: 6px;
    flex-wrap: wrap;
  }
  .wp-body {
    display: flex;
    align-items: center;
    gap: 10px;
  }
  .play-btn {
    background: var(--accent-solid);
    color: var(--accent-contrast);
    border-radius: 999px;
    inline-size: 32px;
    block-size: 32px;
  }
  .play-btn:disabled {
    opacity: var(--disabled-opacity);
  }
  .wave-wrap {
    position: relative;
    flex: 1;
    min-inline-size: 0;
    block-size: 48px;
    border-radius: var(--radius-s);
    background: var(--bg);
    border: 1px solid var(--border);
    padding: 4px 6px;
    cursor: pointer;
  }
  .wave-wrap:focus-visible {
    outline: 2px solid var(--accent-text);
    outline-offset: 1px;
  }
  .wave {
    display: block;
    inline-size: 100%;
    block-size: 100%;
  }
  .wave-note {
    position: absolute;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    pointer-events: none;
  }
  .wave-note.err {
    color: var(--danger);
  }
  .time {
    font-size: var(--fs-xs);
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    color: var(--text-dim);
    white-space: nowrap;
  }
  .on {
    background: var(--accent-soft);
    color: var(--accent-text);
  }
  .wp-err {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    flex-wrap: wrap;
    padding: 6px 8px;
    border-radius: var(--radius-s);
    border: 1px solid var(--danger);
    background: var(--danger-soft);
    color: var(--danger);
    font-size: var(--fs-xs);
  }
  .wp-visemes {
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding-block-start: 8px;
    border-block-start: 1px solid var(--border);
  }
  .wp-vis-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .wp-vis-head .warn-txt {
    color: var(--warning);
    font-weight: 600;
  }
  .wp-words {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
  }
  .wp-word {
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    color: var(--text);
    padding-block: 2px;
    padding-inline: 6px;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .wp-word:hover {
    border-color: var(--accent-solid);
  }
  .wp-word.missing {
    border-color: var(--warning);
    background: var(--warning-soft);
    color: var(--warning);
    font-weight: 600;
  }
  @media (pointer: coarse) {
    .play-btn,
    .wp :global(.icon-btn) {
      min-inline-size: 40px;
      min-block-size: 40px;
    }
    .wp :global(.btn) {
      min-block-size: 40px;
    }
  }
</style>
