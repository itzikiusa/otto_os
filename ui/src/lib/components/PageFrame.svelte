<script lang="ts">
  // A page inside Otto that is kept apart from it: a sandboxed frame whose
  // script cannot reach Otto's document, storage or API. When `version`
  // changes the new page loads behind the old one and takes its place once it
  // is there, so a file that is written often does not flicker.
  //
  // `origin`: the page keeps its own web origin (its sign-in, its storage). Never
  // for a page served by Otto itself — the caller checks; this checks again.
  import { baseUrl } from '../api/client';

  interface Props {
    src: string;
    version?: string | null;
    title: string;
    origin?: boolean;
    testid?: string;
  }
  let { src, version = null, title, origin = false, testid }: Props = $props();

  type Shown = { key: string; src: string };
  let front = $state.raw<Shown | null>(null);
  let back = $state.raw<Shown | null>(null);

  function foreign(url: string): boolean {
    try {
      const to = new URL(url, location.href);
      // This Mac by any name on Otto's own port is Otto.
      const here = /^(localhost|127(\.\d+){3}|\[::1\])$/;
      return [new URL(location.href), new URL(baseUrl(), location.href)].every((own) =>
        to.origin !== own.origin && !(to.port === own.port && here.test(to.hostname) && here.test(own.hostname)));
    } catch {
      return false;
    }
  }
  const sandbox = $derived(origin && foreign(src) ? 'allow-scripts allow-forms allow-same-origin' : 'allow-scripts');

  $effect(() => {
    const next = { key: `${src} ${version ?? ''}`, src };
    if (next.key === front?.key) { back = null; return; }
    if (next.key === back?.key) return;
    // Another page replaces the frame at once; a new version waits its turn.
    if (!front || front.src !== src) { front = next; back = null; } else back = next;
  });
  function ready(key: string): void {
    if (back?.key !== key) return;
    front = back;
    back = null;
  }
  const frames = $derived([front, back].filter((f): f is Shown => !!f));
</script>

<div class="page-frame">
  {#each frames as f (f.key)}
    <iframe {sandbox} src={f.src} {title} referrerpolicy="no-referrer" class:waiting={f === back} inert={f === back} aria-hidden={f === back}
      data-testid={f === back ? undefined : testid} onload={() => ready(f.key)}></iframe>
  {/each}
</div>

<style>
  .page-frame { position: relative; flex: 1; min-block-size: 0; min-inline-size: 0; overflow: hidden; }
  /* A page without its own colours expects white, as in any browser. */
  iframe { position: absolute; inset: 0; inline-size: 100%; block-size: 100%; border: 0; background: Canvas; color-scheme: light; }
  .waiting { visibility: hidden; }
</style>
