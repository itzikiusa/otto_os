<script lang="ts">
  // The one "design every state" wrapper for a loaded list/page: loading,
  // error, empty and loaded — so a failed load can never masquerade as an
  // empty list ("No X yet") and a first load never flashes the empty state.
  //
  //   <LoadState what="scheduled tasks" loading={s.loading} error={s.error}
  //              empty={s.tasks.length === 0} onretry={() => s.load()}>
  //     {#snippet emptyView()}<EmptyState title="No scheduled tasks yet" … />{/snippet}
  //     …the list…
  //   </LoadState>
  //
  // Precedence:
  //   • error + nothing to show  → inline "Couldn’t load {what}" + detail + Retry
  //   • error + stale data       → the data, with a slim "Couldn’t refresh" bar + Retry
  //   • loading + nothing yet    → Skeleton after a ~150 ms grace (the height is
  //                                reserved at once; a fast load never flashes it)
  //   • empty                    → `emptyView` (or nothing)
  //   • else                     → children
  //
  // `variant` matches EmptyState: `page` for a whole pane, `panel` inside a
  // card/list, `compact` for a narrow rail (one line + Retry).
  import { tick, type Snippet } from 'svelte';
  import Icon from './Icon.svelte';
  import Skeleton from './Skeleton.svelte';
  import type { ReadIssue } from '../readIssue';
  import { plainError, signedOut } from '../signedOut';
  import { announceEdge } from '../announce.svelte';

  interface Props {
    /** Noun for the headline: "Couldn’t load {what}". */
    what: string;
    /** Optional exact failure headline for recoverable operations other than loads. */
    errorTitle?: string;
    loading?: boolean;
    /** Human cause of the last failed load (see `loadErrorText`); null/'' = ok. */
    error?: string | null;
    issue?: ReadIssue | null;
    /** Loaded, nothing to show. */
    empty?: boolean;
    onretry?: () => void;
    variant?: 'page' | 'panel' | 'compact';
    /** Skeleton rows on first load. */
    rows?: number;
    emptyView?: Snippet;
    /** Secondary recovery next to Retry on the error view (e.g. "Reload Otto"). */
    errorActions?: Snippet;
    children?: Snippet;
  }
  let { what, errorTitle, loading = false, error: said = null, issue, empty = false, onretry, variant = 'panel', rows = 4, emptyView, errorActions, children }: Props = $props();
  // As a person reads it; `said` keeps what names the sign-in.
  const error = $derived(said && plainError(said));

  // First-load skeleton waits ~150 ms so a fast response never flashes it; the
  // block keeps its height meanwhile so nothing below jumps when it appears.
  let showSkeleton = $state(false);
  const firstLoad = $derived(loading && empty && !error);
  $effect(() => {
    if (!firstLoad) {
      showSkeleton = false;
      return;
    }
    const t = setTimeout(() => (showSkeleton = true), 150);
    return () => clearTimeout(t);
  });
  const skelRows = $derived(variant === 'compact' ? 2 : rows);
  const skelHeight = $derived(variant === 'compact' ? 24 : 36);
  // rows * (row + 8 px gap) + the list's 4 px block padding.
  const reserve = $derived(skelRows * (skelHeight + 8) + 4);

  // The stale bar is inserted together with its text, and WebKit/VoiceOver
  // don't read a status region that way — so a refresh failure over stale data
  // is spoken through the shell's announcer instead, once per distinct error
  // (a re-render with the same error stays quiet; a recovery re-arms it).
  const sayStale = announceEdge();
  $effect(() => {
    sayStale(staleAnnouncement(what, error, empty), { assertive: true });
  });
  /** What the stale bar says to a screen reader; null while it isn't shown. */
  function staleAnnouncement(noun: string, err: string | null, nothing: boolean): string | null {
    return err && !nothing ? `Couldn’t refresh ${noun}. ${err}` : null;
  }

  let staleExpanded = $state(false);
  let focusAnchor = $state<HTMLSpanElement | null>(null);
  let retryPendingFocus = false;

  $effect(() => {
    void error;
    staleExpanded = false;
  });

  function handleRetry(): void {
    retryPendingFocus = true;
    onretry?.();
  }

  // When Retry unmounts the error view while switching to loading or loaded data,
  // prevent focus from falling back to <body> by steering it to a stable target
  // in this region once the transition settles.
  $effect(() => {
    const isErrEmpty = Boolean(error && empty);
    const isLoadingEmpty = Boolean(!isErrEmpty && loading && empty);
    if (!retryPendingFocus || isLoadingEmpty) return;
    void tick().then(() => {
      if (!retryPendingFocus) return;
      const active = document.activeElement;
      if (active && active !== document.body && active !== document.documentElement) {
        retryPendingFocus = false;
        return;
      }
      retryPendingFocus = false;
      const parent = focusAnchor?.parentElement;
      const target =
        parent?.querySelector<HTMLElement>(
          '[data-testid="load-error"] button:not([disabled]), button:not([disabled]), [href], [tabindex]:not([tabindex="-1"]), h1, h2, h3',
        ) ?? focusAnchor;
      if (target) {
        if (!target.hasAttribute('tabindex') && !['BUTTON', 'A', 'INPUT', 'SELECT', 'TEXTAREA'].includes(target.tagName)) {
          target.setAttribute('tabindex', '-1');
        }
        target.focus({ preventScroll: true });
      }
    });
  });
</script>

{#snippet diagnostics()}
  {#if issue}
    {#await import('./ReadDiagnostics.svelte') then view}
      <view.default {issue} stale={!empty} />
    {:catch}
      <span>Preview unavailable. Retry the load.</span>
    {/await}
  {/if}
{/snippet}

<!-- "Signed out of “X”" (a service behind Cloudflare Access): the way back in,
     wherever it is said. -->
{#snippet signInAgain(small: boolean)}
  {#if signedOut(said)}
    {#await import('./signin/SignInAgain.svelte') then view}
      <view.default error={said} {small} onsignedin={onretry} />
    {:catch}<!-- Retry and the sentence itself remain -->{/await}
  {/if}
{/snippet}

<span class="sr-only" role="group" tabindex="-1" bind:this={focusAnchor} aria-label={`${what} region`}></span>
{#if error && empty}
  {#if variant === 'compact'}
    <div class="ls-compact" role="alert" data-testid="load-error">
      <span class="ls-compact-text"><Icon name="warning" size={12} /> {errorTitle ?? `Couldn’t load ${what}`}. <span class="ls-detail">{error}</span></span>
      {#if onretry || issue || errorActions}
        <div class="ls-actions">
          {@render signInAgain(true)}
          {#if onretry}<button class="btn small" onclick={handleRetry} disabled={loading}>{loading ? 'Retrying…' : 'Retry'}</button>{/if}
          {@render diagnostics()}
          {#if errorActions}{@render errorActions()}{/if}
        </div>
      {/if}
    </div>
  {:else}
    <div class="ls-error" class:page={variant === 'page'} role="alert" data-testid="load-error">
      <div class="ls-icon"><Icon name="warning" size={variant === 'page' ? 26 : 24} /></div>
      <h3>{errorTitle ?? `Couldn’t load ${what}`}</h3>
      <p class="ls-detail">{error}</p>
      {#if onretry || issue || errorActions}
        <div class="ls-actions">
          {@render signInAgain(false)}
          {#if onretry}
            <button class="btn ls-retry" onclick={handleRetry} disabled={loading}>
              <Icon name="refresh" size={13} />
              {loading ? 'Retrying…' : 'Retry'}
            </button>
          {/if}
          {@render diagnostics()}
          {#if errorActions}{@render errorActions()}{/if}
        </div>
      {/if}
    </div>
  {/if}
{:else if loading && empty}<!-- ui-guards: allow — this region mounts EMPTY; its text arrives after the grace (showSkeleton), a change it does speak -->
  <div class="ls-loading" class:page={variant === 'page'} role="status" aria-label="Loading {what}" style="min-block-size:{reserve}px">
    <!-- A live region announces its CONTENT, not its aria-label: the text is
         what tells a screen reader a load is under way (after the same grace,
         so a fast load stays silent). -->
    {#if showSkeleton}<span class="sr-only">Loading {what}…</span><Skeleton announce={false} grace={false} rows={skelRows} height={skelHeight} />{/if}
  </div>
{:else if empty}
  {#if emptyView}{@render emptyView()}{/if}
{:else}
  {#if error}
    {@const longStale = error.length > 90}
    <div class="ls-stale" data-testid="load-stale">
      <div class="ls-stale-row">
        <Icon name="warning" size={12} />
        <span class="ls-stale-text" class:expanded={staleExpanded} title={error}>
          Couldn’t refresh {what} — showing the last good load.{#if !longStale || staleExpanded}{` ${error}`}{/if}
        </span>
        {#if longStale}
          <button type="button" class="btn small ghost" aria-expanded={staleExpanded} onclick={() => (staleExpanded = !staleExpanded)}>
            {staleExpanded ? 'Hide' : 'Details'}
          </button>
        {/if}
        {@render signInAgain(true)}
        {#if onretry}<button class="btn small ghost" onclick={handleRetry} disabled={loading}>Retry</button>{/if}
        {@render diagnostics()}
      </div>
    </div>
  {/if}
  {#if children}{@render children()}{/if}
{/if}

<style>
  .ls-error {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 8px;
    padding: 40px 24px;
    text-align: center;
    color: var(--text-dim);
  }
  .ls-error.page {
    width: 100%;
    box-sizing: border-box;
    padding: 15vh 24px 48px;
  }
  .ls-icon {
    width: 56px;
    height: 56px;
    border-radius: var(--radius-l);
    background: var(--danger-soft);
    border: 1px solid var(--border);
    display: grid;
    place-items: center;
    margin-bottom: 4px;
    color: var(--danger);
  }
  h3 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
    color: var(--text);
  }
  .page h3 {
    font-size: var(--fs-l);
  }
  .ls-detail {
    margin: 0;
    font-size: var(--fs-s);
    max-width: 420px;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .ls-actions {
    display: flex;
    flex-wrap: wrap;
    justify-content: center;
    gap: 8px;
    margin-top: 8px;
  }
  .ls-compact .ls-actions { margin: 0; justify-content: flex-start; }
  .ls-retry {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .ls-loading {
    padding: 8px 12px;
  }
  .ls-loading.page {
    padding: 24px;
  }
  .ls-compact {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: 6px;
    padding: 8px 10px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
  .ls-compact-text {
    color: var(--danger);
    overflow-wrap: anywhere;
  }
  .ls-compact .ls-detail {
    color: var(--text-dim);
    font-size: var(--fs-xs);
  }
  @media (max-width: 640px), (pointer: coarse) {
    .ls-compact button, .ls-stale button, .ls-retry { min-block-size: 44px; min-inline-size: 44px; }
  }
  .ls-stale {
    /* Stays at the top of its scroller while the stale list scrolls under it. */
    position: sticky;
    inset-block-start: 0;
    z-index: var(--z-sticky);
    padding: 6px 12px;
    font-size: var(--fs-xs);
    color: var(--warning);
    border-block-end: 1px solid var(--border);
    /* Opaque base so list rows don't show through while it is stuck. */
    background: linear-gradient(var(--warning-soft), var(--warning-soft)), var(--surface);
  }
  .ls-stale-row:has(:global(.ls-info)) { flex-wrap: wrap; }
  .ls-stale-row:has(:global(.ls-info)) .ls-stale-text { flex-basis: calc(100% - 18px); }
  .ls-stale-row {
    display: flex;
    gap: 6px;
    align-items: flex-start;
  }
  .ls-stale-text {
    flex: 1;
    min-width: 0;
    line-height: 1.4;
    white-space: normal;
    overflow-wrap: anywhere;
  }
</style>
