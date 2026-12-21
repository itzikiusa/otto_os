<script lang="ts">
  // The one tour film (Help page). Plays `lib/walkthroughs/film.json`'s file
  // with a playback indicator and searchable chapter list; a chapter whose `section` names an
  // existing guide links to it ("Read the guide"), and guides seek back here
  // through `playAt()` ("Watch this part").
  //
  // HOSTING: the MP4/poster/captions are NOT bundled with the app. They live on
  // the rolling `walkthroughs` GitHub release (or VITE_WALKTHROUGHS_V2_BASE /
  // VITE_WALKTHROUGHS_BASE — a mirror, CDN or local screening server).
  //
  // GitHub serves release assets through a 302 to a short-lived signed URL, and
  // WebKit (the desktop webview) refuses a <video src> that redirects
  // (MEDIA_ERR_SRC_NOT_SUPPORTED — Chromium tolerates it, which is why this only
  // bites in the app). The daemon resolves the hop (`GET /walkthroughs/resolve`)
  // and the element gets the final URL; the raw URL is the fallback when the
  // daemon can't resolve it (offline, a remote browser without the route…).
  //
  // CAPTIONS: GitHub's asset host sends no CORS headers, so a remote <track> can
  // never load from it (and `crossorigin` on the <video> would break playback
  // outright). Captions therefore come from a VTT bundled next to film.json
  // (played from a same-origin blob: URL), or — for a non-GitHub base that is
  // expected to send CORS headers — straight from the host.
  //
  // States: no manifest (quiet "not in this build" card) · loading (poster +
  // "Loading…") · unavailable (inline message + Retry, never a raw error) ·
  // playing.
  import { onDestroy } from 'svelte';
  import { api } from '../../lib/api/client';
  import type { ResolveWalkthroughResp } from '../../lib/api/types';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { chapterAt, timeLabel, type FilmManifest } from './guide';
  import { transcript } from './context';
  import { BUNDLED_CAPTIONS } from './tourManifest';

  interface Props {
    film: FilmManifest | null;
    /** Guide ids that exist (a chapter links to its guide only when it does). */
    guideIds: Set<string>;
    /** Open a guide (from a chapter's "Read the guide"), carrying the chapter id. */
    onopenguide: (id: string, chapterId?: string) => void;
    /** Pause playback while hidden (e.g. mobile rail filter active). */
    paused?: boolean;
  }
  let { film, guideIds, onopenguide, paused = false }: Props = $props();

  const customBase: string | undefined =
    import.meta.env.VITE_WALKTHROUGHS_V2_BASE?.trim() || import.meta.env.VITE_WALKTHROUGHS_BASE?.trim() || undefined;
  const BASE: string = (customBase ?? 'https://github.com/itzikiusa/otto_os/releases/download/walkthroughs').replace(
    /\/+$/,
    '',
  );
  const isGithub = BASE.startsWith('https://github.com/');

  function assetUrl(file: string): string {
    return `${BASE}/${file}`;
  }

  let videoEl: HTMLVideoElement | null = $state(null);
  let filmEl: HTMLElement | undefined = $state();
  let src = $state<string | null>(null);
  let status = $state<'loading' | 'ready' | 'failed'>('loading');
  let currentTime = $state(0);
  let mediaDuration = $state(0);
  let captionsOn = $state(true);
  let captionsState = $state<'loading' | 'ready' | 'failed'>('loading');
  let captionsReloadNonce = $state(0);
  let playBlocked = $state(false);
  let pendingSeek: number | null = null;
  let resolveNonce = 0;

  $effect(() => {
    if (paused && videoEl && !videoEl.paused) {
      videoEl.pause();
    }
  });

  const duration = $derived(mediaDuration || film?.duration || 0);
  const chapters = $derived(film?.chapters ?? []);
  const activeChapter = $derived(chapterAt(chapters, currentTime));
  let showOfflineChapters = $state(false);
  let chapterQuery = $state('');
  const visibleChapters = $derived(chapters.filter(c => c.title.toLowerCase().includes(chapterQuery.trim().toLowerCase())));

  // Captions: bundled VTT → blob URL; else remote only from a CORS-capable host.
  const loadBundledVtt = $derived(film?.captions ? BUNDLED_CAPTIONS[film.captions] : undefined);
  let bundledVtt = $state<string | undefined>(undefined);
  const cues = $derived(transcript(bundledVtt ?? ''));
  $effect(() => {
    void captionsReloadNonce;
    bundledVtt = undefined;
    const load = loadBundledVtt;
    if (!load) {
      captionsState = film?.captions && !isGithub ? 'loading' : 'ready';
      return;
    }
    captionsState = 'loading';
    let live = true;
    void load().then(
      (raw) => {
        if (live) {
          bundledVtt = raw;
          captionsState = 'ready';
        }
      },
      () => {
        if (live) captionsState = 'failed';
      },
    );
    return () => {
      live = false;
    };
  });
  let captionsBlob: string | null = null;
  const captionsSrc = $derived.by(() => {
    if (captionsBlob) URL.revokeObjectURL(captionsBlob);
    captionsBlob = null;
    if (!film?.captions) return null;
    if (loadBundledVtt) {
      if (!bundledVtt) return null;
      captionsBlob = URL.createObjectURL(new Blob([bundledVtt], { type: 'text/vtt' }));
      return captionsBlob;
    }
    return isGithub ? null : assetUrl(film.captions);
  });
  function retryCaptions(): void {
    captionsReloadNonce++;
  }
  // A remote track needs a CORS-mode media request (never for GitHub, see above).
  const corsMode = $derived(!!captionsSrc && !loadBundledVtt ? 'anonymous' : undefined);
  onDestroy(() => {
    if (captionsBlob) URL.revokeObjectURL(captionsBlob);
  });

  const resolvedUrlCache = new Map<string, string>();
  async function resolve(): Promise<void> {
    if (!film) return;
    const raw = assetUrl(film.file);
    const cached = resolvedUrlCache.get(raw);
    if (cached) {
      src = cached;
      return;
    }
    const nonce = ++resolveNonce;
    let url = raw;
    let cacheable = !isGithub;
    if (isGithub) {
      try {
        const resolved = (await api.get<ResolveWalkthroughResp>(`/walkthroughs/resolve?url=${encodeURIComponent(raw)}`)).url;
        if (resolved) {
          url = resolved;
          cacheable = true;
        }
      } catch {
        url = raw;
      }
    }
    if (cacheable) resolvedUrlCache.set(raw, url);
    if (nonce === resolveNonce) src = url;
  }

  $effect(() => {
    if (!film) return;
    status = 'loading';
    src = null;
    void resolve();
  });

  function retry(): void {
    // The signed URL expires (~1h) — re-resolve rather than re-hit a dead one.
    if (film) resolvedUrlCache.delete(assetUrl(film.file));
    status = 'loading';
    src = null;
    playBlocked = false;
    void resolve();
  }

  function applyCaptions(): void {
    const t = videoEl?.textTracks?.[0];
    if (t) t.mode = captionsOn ? 'showing' : 'hidden';
  }

  // Native video controls (including fullscreen) also change this track.
  // Keep the external CC button truthful without resetting a saved preference
  // while a replacement video is still loading after Retry.
  $effect(() => {
    const video = videoEl;
    const tracks = video?.textTracks;
    if (!video || !tracks) return;
    const syncCaptions = () => {
      if (video.readyState >= 1 && tracks[0]) captionsOn = tracks[0].mode === 'showing';
    };
    tracks.addEventListener('change', syncCaptions);
    return () => tracks.removeEventListener('change', syncCaptions);
  });

  function toggleCaptions(): void {
    captionsOn = !captionsOn;
    applyCaptions();
  }

  function startPlayback(): void {
    if (!videoEl) return;
    playBlocked = false;
    void videoEl.play().catch((err) => {
      if (err instanceof DOMException && err.name === 'AbortError') return;
      playBlocked = true;
    });
  }

  function onMetadata(): void {
    status = 'ready';
    mediaDuration = Number.isFinite(videoEl?.duration) ? (videoEl?.duration ?? 0) : 0;
    applyCaptions();
    if (videoEl && pendingSeek !== null) {
      videoEl.currentTime = pendingSeek;
      pendingSeek = null;
      revealPlayer();
      startPlayback();
    }
  }

  /** Seek to `seconds` and play (queued until the metadata is in). Used by the
   *  chapter list and the guides' "Watch this part". */
  export function playAt(seconds: number): void {
    revealPlayer();
    currentTime = seconds;
    playBlocked = false;
    if (status === 'failed') {
      pendingSeek = seconds;
      retry();
      return;
    }
    if (videoEl && videoEl.readyState >= 1) {
      videoEl.currentTime = seconds;
      startPlayback();
    } else {
      pendingSeek = seconds;
    }
  }

  function revealPlayer(): void {
    // Only explicit playback requests reveal the film; timeupdate must leave
    // readers where they scrolled. Instant also respects reduced motion.
    filmEl?.querySelector('.film-frame')?.scrollIntoView({ block: 'nearest', inline: 'nearest', behavior: 'instant' });
  }
</script>

<section class="film" bind:this={filmEl} aria-label="Tour film" data-testid="tour-film">
  {#if !film}
    <div class="film-missing" data-testid="tour-film-missing">
      <span class="film-missing-icon" aria-hidden="true"><Icon name="play" size={14} /></span>
      <span>The tour film isn’t part of this build. The guides below cover everything it shows.</span>
    </div>
  {:else}
    {#if status === 'failed'}
      <div class="film-frame fallback" data-testid="tour-film-unavailable">
        <LoadState
          what="the tour film"
          errorTitle="Tour video unavailable"
          error="The guides work offline."
          empty
          variant="compact"
          onretry={retry}
        >
          {#snippet errorActions()}
            <a class="btn small ghost" href={assetUrl(film.file)} target="_blank" rel="noopener noreferrer">
              Open in browser <Icon name="external" size={12} />
            </a>
          {/snippet}
        </LoadState>
      </div>
    {:else}
      <div class="film-frame" class:loading={status === 'loading'}>
        <!-- preload="metadata": only the moov atom + first frame are fetched
             until the viewer presses play. The soundtrack never autoplays.
             The captions <track> stays mounted (without src when unavailable). -->
        <video
          bind:this={videoEl}
          class="film-video"
          controls
          preload="metadata"
          playsinline
          crossorigin={corsMode}
          poster={film.poster ? assetUrl(film.poster) : undefined}
          src={src ?? undefined}
          onloadedmetadata={onMetadata}
          oncanplay={() => (status = 'ready')}
          onplay={() => (playBlocked = false)}
          ontimeupdate={() => (currentTime = videoEl?.currentTime ?? 0)}
          onerror={() => (status = 'failed')}
          data-testid="tour-film-video"
        >
          <track
            kind="captions"
            srclang="en"
            label="English"
            src={captionsSrc ?? undefined}
            default={!!captionsSrc}
            onload={() => (captionsState = 'ready')}
            onerror={() => (captionsState = 'failed')}
          />
        </video>
        {#if status === 'loading'}
          <div class="film-loading" role="img" aria-label="Loading the tour"><span class="spinner" style:--spinner-size="24px" aria-hidden="true"></span></div>
        {/if}
      </div>
    {/if}

    {#if status !== 'failed'}
      <div class="film-meta">
        <div class="film-caption">
          <strong>Tour of Otto</strong>
          {#if duration}<span class="dim">{timeLabel(duration)}{chapters.length ? ` · ${chapters.length} chapters` : ''}</span>{/if}
        </div>
        {#if playBlocked}
          <button class="btn small primary" onclick={startPlayback}>
            <Icon name="play" size={12} /> Play from {timeLabel(currentTime)}
          </button>
        {/if}
        {#if captionsState === 'failed'}
          <LoadState what="captions" variant="compact" error="Captions unavailable" empty={false} onretry={retryCaptions} />
        {:else if captionsSrc}
          <button
            class="btn small ghost cc"
            aria-pressed={captionsOn}
            onclick={toggleCaptions}
            title={captionsOn ? 'Hide captions' : 'Show captions'}
          >
            CC {captionsOn ? 'on' : 'off'}
          </button>
        {/if}
      </div>

      {#if chapters.length && duration}
        <progress aria-label="Tour playback" max={duration} value={currentTime}
          aria-valuetext="{timeLabel(currentTime)} of {timeLabel(duration)} · {activeChapter?.title ?? 'Tour'}"></progress>
      {/if}
    {:else if chapters.length}
      <button class="btn small ghost chapter-toggle" aria-expanded={showOfflineChapters} onclick={() => (showOfflineChapters = !showOfflineChapters)}>
        <Icon name={showOfflineChapters ? 'chevronDown' : 'chevronRight'} size={12} /> {chapters.length} chapters
      </button>
    {/if}

    {#if cues.length}
      <details class="transcript">
        <summary>Read the tour transcript</summary>
        {#each chapters as chapter (chapter.id)}
          <h3>{timeLabel(chapter.start)} · {chapter.title}</h3>
          {#each cues.filter(c => c.start >= chapter.start && c.start < chapter.start + chapter.duration) as cue (cue.start)}
            <p>{cue.text}</p>
          {/each}
        {/each}
      </details>
    {/if}
    {#if chapters.length && (status !== 'failed' || showOfflineChapters)}
      <input dir="auto" class="input chapter-query" type="search" aria-label="Find a chapter" placeholder="Find a chapter…" bind:value={chapterQuery} />
      {#if !visibleChapters.length}<span class="dim">No chapters match this search.</span>{/if}
      <ol class="chapters" aria-label="Chapters">
        {#each visibleChapters as c (c.id)}
          <li class="chapter" class:active={activeChapter?.id === c.id}>
            <button
              class="chapter-play"
              aria-current={activeChapter?.id === c.id ? 'step' : undefined}
              onclick={() => playAt(c.start)}
              title="Play from {timeLabel(c.start)}"
            >
              <span class="chapter-time">{timeLabel(c.start)}</span>
              <span class="chapter-title">{c.title}</span>
            </button>
            {#if guideIds.has(c.section)}
              <button class="chapter-guide" onclick={() => onopenguide(c.section, c.id)}>Read the guide</button>
            {/if}
          </li>
        {/each}
      </ol>
    {/if}
  {/if}
</section>

<style>
  .transcript { padding-block: 8px; font-size: var(--fs-s); line-height: 1.5; }
  .transcript h3 { font-size: var(--fs-m); margin: 12px 0 4px; }
  .transcript p { margin: 4px 0; }
  .transcript summary { cursor: pointer; }
  .film {
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-width: 880px;
  }
  .film-frame {
    position: relative;
    aspect-ratio: 16 / 9;
    max-height: 52vh;
    width: 100%;
    border-radius: var(--radius-m);
    overflow: hidden;
    border: 1px solid var(--border);
    /* The letterbox behind the film is black in every theme, like any player. */
    background: var(--media-letterbox);
  }
  .film-video {
    display: block;
    width: 100%;
    height: 100%;
    object-fit: contain;
  }
  .film-loading {
    position: absolute;
    inset: 0;
    display: grid;
    place-items: center;
    font-size: var(--fs-s);
    color: color-mix(in srgb, var(--on-scrim) 70%, transparent);
    pointer-events: none;
  }
  .film-frame.fallback {
    /* No 16:9 box for a film that isn't there: a compact inline notice. */
    aspect-ratio: auto;
    padding: var(--sp-3);
    box-sizing: border-box;
    max-height: none;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    background: var(--surface-2);
    border-style: dashed;
    color: var(--text);
  }
  .film-missing {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 10px 12px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .film-missing-icon {
    display: grid;
    place-items: center;
    width: 26px;
    height: 26px;
    border-radius: 50%;
    background: var(--hover);
    flex-shrink: 0;
  }
  .film-meta {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: var(--fs-s);
  }
  .film-caption {
    display: flex;
    align-items: baseline;
    gap: 8px;
  }
  .cc[aria-pressed='true'] {
    color: var(--accent-text);
  }
  progress { inline-size: 100%; block-size: 6px; accent-color: var(--accent); }
  .chapter-query { inline-size: min(100%, 320px); }
  .chapter-toggle { align-self: flex-start; }
  .film-frame.fallback :global(.ls-compact) {
    inline-size: 100%;
    box-sizing: border-box;
    flex-flow: row wrap;
    align-items: center;
    padding: 0;
  }
  .film-frame.fallback :global(.ls-compact-text) { flex: 1 1 240px; }
  .chapters {
    list-style: none;
    margin: 0;
    padding: 0;
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(min(240px, 100%), 1fr));
    gap: 4px;
  }
  .chapter {
    display: flex;
    align-items: center;
    border-radius: var(--radius-s);
    min-width: 0;
  }
  .chapter.active {
    background: var(--accent-soft);
  }
  .chapter-play {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: baseline;
    gap: 8px;
    padding: 6px 8px;
    border: 0;
    background: transparent;
    color: var(--text);
    font-size: var(--fs-s);
    text-align: start;
    cursor: pointer;
    border-radius: var(--radius-s);
  }
  .chapter-play:hover {
    background: var(--hover);
  }
  .chapter-time {
    color: var(--text-dim);
    font-variant-numeric: tabular-nums;
    font-size: var(--fs-xs);
    white-space: nowrap;
  }
  .chapter-title {
    overflow-wrap: anywhere;
  }
  .chapter.active .chapter-title {
    color: var(--accent-text);
  }
  .chapter-guide {
    flex-shrink: 0;
    border: 0;
    background: transparent;
    color: var(--accent-text);
    font-size: var(--fs-xs);
    padding: 6px 8px;
    cursor: pointer;
    border-radius: var(--radius-s);
  }
  .chapter-guide:hover {
    background: var(--hover);
  }
  .dim {
    color: var(--text-dim);
  }
  @media (max-width: 1024px), (pointer: coarse) {
    .chapter-query, .chapter-toggle, .film-frame.fallback :global(.btn),
    .chapter-play,
    .chapter-guide,
    .cc {
      min-height: 44px;
    }
  }
</style>
