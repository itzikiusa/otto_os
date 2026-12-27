<script module lang="ts">
  import type { Rect } from '../../../lib/nativeBrowser';
</script>

<script lang="ts">
  // The place of one native web view: keeps it at this element's position,
  // takes it off screen while a menu or dialog lies over the page (a native
  // view paints above all of Otto), and shows what the page cannot say itself:
  // that it did not load, stopped, or lost its file.
  import { untrack } from 'svelte';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Notice from '../../../lib/components/Notice.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { ctxMenu } from '../../../lib/contextmenu.svelte';
  import { openExternal, safeHttpUrl } from '../../../lib/external';
  import { keyContext } from '../../../lib/keys';
  import { nativeBrowser } from '../../../lib/nativeBrowser';
  import { usePageActive } from '../../../lib/pageActive.svelte';
  import { ui } from '../../../lib/stores/ui.svelte';
  import FindBar from './FindBar.svelte';
  import { nativePages, type PageHost } from './pages.svelte';
  import { problemWords } from './problemWords';

  interface Props {
    id: string;
    /** What the page should show; a change presents it again. */
    address: string;
    /** Put the page at `rect`, loading it when needed. */
    present: (rect: Rect) => Promise<unknown>;
    host?: PageHost;
    /** Something of Otto's lies over the page (the address suggestions). */
    covered?: boolean;
    /** ⌘F anywhere on Otto's page finds here. */
    claimFind?: boolean;
    label: string;
  }
  let { id: given, address, present, host = {}, covered = false, claimFind = true, label }: Props = $props();
  // By its value: a new title makes a new tab object, which must not end the
  // effects below (they close the find bar and take the page off screen).
  const id = $derived(given);
  const pageActive = usePageActive();

  let hostEl = $state<HTMLDivElement | null>(null);
  let finding = $state(false);
  let findBar = $state<ReturnType<typeof FindBar> | null>(null);
  /** The page as it was, shown while the page itself is off screen. */
  let picture = $state('');
  const page = $derived(nativePages.get(id));
  const problem = $derived(page?.problem ?? null);
  const words = $derived(problem && problemWords(problem));
  const under = $derived(!pageActive() || covered || ui.overlayOpen || ctxMenu.open);

  export function openFind(): void {
    if (finding) findBar?.focus();
    finding = true;
  }
  function closeFind(): void {
    finding = false;
    void nativePages.find(id, '');
    void nativeBrowser.act(id, 'focus').catch(() => undefined);
  }

  function rect(): Rect | null {
    if (!hostEl) return null;
    const r = hostEl.getBoundingClientRect();
    if (r.width < 1 || r.height < 1) return null;
    // Otto's own zoom magnifies the whole window from its top left without a
    // reflow, so CSS pixels are scaled to the points the view is placed in.
    const z = ui.zoom || 1;
    return { x: r.left * z, y: r.top * z, width: r.width * z, height: r.height * z };
  }

  /** The tab whose view is on screen from here. */
  let onScreen: string | null = null;
  let turn = 0;

  function putOn(tab: string): void {
    const at = rect();
    if (!at) return; // laid out later: the resize observer comes back here
    const mine = ++turn;
    if (onScreen && onScreen !== tab) nativePages.hide(onScreen);
    onScreen = tab;
    void present(at).then(() => {
      if (mine === turn) picture = '';
      else if (onScreen !== tab) nativePages.hide(tab); // covered while it was still opening
    });
  }
  async function takeOff(tab: string, keepPicture: boolean): Promise<void> {
    const mine = ++turn;
    if (onScreen !== tab) return;
    if (keepPicture) {
      // About 20 ms. A page too busy to answer is not waited for.
      const shot = await Promise.race([
        nativeBrowser.act<{ image: string }>(tab, 'snapshot').catch(() => null),
        new Promise<null>((give) => setTimeout(() => give(null), 150)),
      ]);
      if (mine !== turn) return;
      picture = shot?.image ?? '';
    }
    nativePages.hide(tab);
    onScreen = null;
  }

  $effect(() => {
    void address;
    const tab = id, active = pageActive(), over = under, broken = !!problem;
    if (!hostEl) return;
    untrack(() => (over || broken ? void takeOff(tab, active && over && !broken) : putOn(tab)));
  });
  $effect(() => {
    const tab = id;
    return () => {
      turn++;
      picture = '';
      finding = false;
      if (onScreen === tab) { nativePages.hide(tab); onScreen = null; }
    };
  });

  // Keep the view on this element: at most one move per frame.
  $effect(() => {
    const el = hostEl, tab = id;
    if (!el) return;
    void ui.zoom;
    let frame = 0, last = '';
    const move = (): void => {
      frame = 0;
      if (!untrack(pageActive)) { last = ''; void takeOff(tab, false); return; }
      const at = rect();
      if (!at) { last = ''; void takeOff(tab, false); return; } // the pane was folded away
      const key = [at.x, at.y, at.width, at.height].map(Math.round).join();
      if (key === last) return;
      last = key;
      if (onScreen === tab) void nativeBrowser.bounds(tab, at);
      else if (!untrack(() => under || !!problem)) putOn(tab);
    };
    const sync = (): void => { frame ||= requestAnimationFrame(move); };
    const sizes = new ResizeObserver(sync);
    sizes.observe(el);
    window.addEventListener('resize', sync);
    window.addEventListener('transitionend', sync, true); // a side pane slid
    sync();
    return () => {
      if (frame) cancelAnimationFrame(frame);
      sizes.disconnect();
      window.removeEventListener('resize', sync);
      window.removeEventListener('transitionend', sync, true);
    };
  });

  $effect(() => nativePages.host(id, {
    ...host,
    chord(chord) {
      if (chord === 'find') openFind();
      else if (chord === 'find-next' || chord === 'find-previous') { if (finding) findBar?.step(chord === 'find-previous'); else openFind(); }
      else if (chord === 'print') void nativePages.act(id, 'print');
      else host.chord?.(chord);
    },
  }));
  // ⌘F with the focus in Otto's own part of this page.
  $effect(() => {
    if (!claimFind || !pageActive()) return;
    const find = (): boolean => { if (problem) return false; openFind(); return true; };
    keyContext.pageFind = find;
    return () => { if (keyContext.pageFind === find) keyContext.pageFind = null; };
  });

  async function goOn(): Promise<void> {
    // The yes is for this tab and this failure. Either can change behind the question.
    const tab = id, asked = problem;
    if (!asked) return;
    const ok = await confirmer.ask(
      `Otto cannot tell whether this is really ${asked.host}. Anything you type or see there could reach someone else. Otto allows this certificate until you quit.`,
      { title: 'Open the page anyway?', confirmLabel: 'Open anyway', danger: true },
    );
    if (ok) await nativePages.proceed(tab, asked);
  }
  const outside = $derived(safeHttpUrl(problem?.url));
</script>

{#if finding && !problem}
  <FindBar bind:this={findBar} search={(text, backwards) => nativePages.find(id, text, backwards)} onclose={closeFind} />
{/if}
{#if page?.missing}
  <Notice tone="warn" title="The file is gone" testid="page-missing">You see it as it was. It shows again when the file returns.</Notice>
{:else if page?.changed}
  <Notice tone="info" title="The file changed" testid="page-changed" action={{ label: 'Reload', onclick: () => void nativePages.reload(id) }}>
    Reloading clears what you typed in the page.
  </Notice>
{/if}
<div class="progress" aria-hidden="true">
  {#if page?.loading && !problem}<span style:inline-size="{Math.max(8, Math.round(page.progress * 100))}%"></span>{/if}
</div>
<div class="native-page" bind:this={hostEl} role="group" aria-label={label} aria-busy={!!page?.loading} data-testid="native-page">
  {#if words && problem}
    <div class="problem" data-testid="page-problem" data-reason={problem.reason}>
      <EmptyState variant="page" tone="error" headingLevel={2} icon={words.icon} title={words.title} body={words.body}
        actionLabel={words.retry} onaction={() => void nativePages.reload(id)}>
        <div class="more">
          {#if page?.url && page.url !== problem.url}<button type="button" class="btn ghost" onclick={() => void nativePages.back(id)}>Go back</button>{/if}
          {#if outside}<button type="button" class="btn ghost" onclick={() => void openExternal(outside)}>Open in default browser</button>{/if}
          {#if problem.proceed}<button type="button" class="btn ghost" onclick={() => void goOn()}>Open anyway…</button>{/if}
        </div>
        {#if problem.detail}<p class="detail" dir="auto">{problem.detail}</p>{/if}
      </EmptyState>
    </div>
  {:else if picture}
    <img class="picture" src={picture} alt="" />
  {/if}
</div>

<style>
  .native-page { flex: 1; min-inline-size: 0; min-block-size: 0; position: relative; overflow: hidden; background: var(--surface); }
  .problem { position: absolute; inset: 0; overflow: auto; padding-inline: var(--sp-6); }
  .more { display: flex; flex-wrap: wrap; justify-content: center; gap: var(--sp-4); margin-block-start: var(--sp-4); }
  .detail { max-inline-size: 60ch; margin: var(--sp-6) auto 0; font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  .picture { display: block; inline-size: 100%; block-size: 100%; object-fit: cover; object-position: top left; }
  .progress { flex: none; block-size: 2px; background: var(--surface); }
  .progress span { display: block; block-size: 100%; background: var(--accent-solid); }
  @media (pointer: coarse) { .more :global(.btn) { min-block-size: var(--hit-min); } }
</style>
