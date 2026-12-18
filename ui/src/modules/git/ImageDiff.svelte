<script lang="ts">
  // G-112: a changed image in a commit as before / after, each with its
  // pixel size. Bytes come from GET /repos/{id}/file/raw (Bearer auth, so an
  // object URL rather than a plain src).
  import { authedBlobUrl, ApiError } from '../../lib/api/client';
  import { rawFileUrl } from '../../lib/api/git';
  import Skeleton from '../../lib/components/Skeleton.svelte';

  interface Props {
    repoId: string;
    sha: string;
    path: string;
    oldPath?: string | null;
    status?: string | null;
  }
  let { repoId, sha, path, oldPath = null, status = null }: Props = $props();

  type Side = { label: string; state: 'loading' | 'none' | 'error'; text?: string } | { label: string; state: 'ready'; url: string; size?: string };
  let sides = $state<Side[]>([]);

  $effect(() => {
    const want: [string, string | null, string][] = [
      ['Before', status === 'added' ? null : oldPath ?? path, `${sha}^`],
      ['After', status === 'deleted' ? null : path, sha],
    ];
    sides = want.map(([label, p]) => ({ label, state: p ? 'loading' : 'none' }));
    const urls: string[] = [];
    let live = true;
    want.forEach(([label, p, rev], i) => {
      if (!p) return;
      authedBlobUrl(rawFileUrl(repoId, p, rev)).then(
        (url) => {
          if (!live) {
            URL.revokeObjectURL(url);
            return;
          }
          urls.push(url);
          sides[i] = { label, state: 'ready', url };
        },
        (e: unknown) => {
          const text = e instanceof ApiError && e.status === 413 ? 'Too large to preview' : 'Couldn’t load the image';
          if (live) sides[i] = { label, state: 'error', text };
        },
      );
    });
    return () => {
      live = false;
      urls.forEach((u) => URL.revokeObjectURL(u));
    };
  });

  function measured(i: number, img: HTMLImageElement): void {
    const s = sides[i];
    if (s?.state === 'ready') sides[i] = { ...s, size: `${img.naturalWidth} × ${img.naturalHeight}` };
  }
</script>

<div class="img-diff" data-testid="image-diff">
  {#each sides as s, i (s.label)}
    <figure class="img-side">
      <figcaption class="dim">{s.label}{#if s.state === 'ready' && s.size} · {s.size}{/if}</figcaption>
      {#if s.state === 'ready'}
        <img src={s.url} alt="{s.label}: {path}" onload={(e) => measured(i, e.currentTarget as HTMLImageElement)} />
      {:else if s.state === 'loading'}
        <Skeleton rows={1} height={120} label="the image" />
      {:else if s.state === 'none'}
        <span class="dim">{i === 0 ? 'New file' : 'Deleted'}</span>
      {:else}
        <span class="dim">{s.text}</span>
      {/if}
    </figure>
  {/each}
</div>

<style>
  .img-diff {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(160px, 1fr));
    gap: 12px;
    padding: 8px 12px;
  }
  .img-side {
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
  }
  .img-side img {
    max-width: 100%;
    max-height: 320px;
    object-fit: contain;
    align-self: start;
    background: repeating-conic-gradient(var(--surface) 0 25%, var(--border) 0 50%) 0 0 / 16px 16px;
  }
  figcaption {
    font-size: var(--fs-xs);
  }
</style>
