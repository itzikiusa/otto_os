<script lang="ts" module>
  // One shared player for every Create audio line: starting one line stops
  // the one before, unless both were started together (ambience + music).
  let current: HTMLAudioElement | null = null;
  const together = new Set<HTMLAudioElement>();
  export function stopAll(): void {
    current?.pause();
    for (const a of together) a.pause();
    together.clear();
    current = null;
  }
</script>

<script lang="ts">
  // A big round play button with a plain label: who says it, or what it is.
  import { onDestroy, untrack } from 'svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import { fetchTtsClipAudioUrl } from '../../../lib/api/media';
  import { toasts } from '../../../lib/toast.svelte';

  interface Props {
    clipId: string;
    title: string;
    detail?: string;
    /** Keeps playing beside others (place sounds, music). */
    loop?: boolean;
    /** Bumped by a parent to start this line together with others. */
    playTick?: number;
  }
  let { clipId, title, detail, loop = false, playTick = 0 }: Props = $props();

  let audio: HTMLAudioElement | null = null;
  let url: string | null = null;
  let loadedClipId = '';
  let loadSeq = 0;
  let destroyed = false;
  let playing = $state(false);
  let loading = $state(false);

  function resetAudio(): void {
    if (audio) {
      audio.pause();
      if (current === audio) current = null;
      together.delete(audio);
      audio = null;
    }
    if (url) {
      URL.revokeObjectURL(url);
      url = null;
    }
    loadedClipId = '';
    playing = false;
  }

  async function ensure(targetClipId: string, seq: number): Promise<HTMLAudioElement | null> {
    if (audio && url && loadedClipId === targetClipId) return audio;
    resetAudio();
    const fetchedUrl = await fetchTtsClipAudioUrl(targetClipId);
    if (destroyed || seq !== loadSeq || clipId !== targetClipId) {
      URL.revokeObjectURL(fetchedUrl);
      return null;
    }
    const a = new Audio(fetchedUrl);
    a.loop = loop;
    a.onplay = () => { if (!destroyed && audio === a) playing = true; };
    a.onpause = a.onended = () => { if (!destroyed && audio === a) playing = false; };
    url = fetchedUrl;
    audio = a;
    loadedClipId = targetClipId;
    return a;
  }

  async function toggle(withOthers = false): Promise<void> {
    if (!withOthers && playing) {
      audio?.pause();
      return;
    }
    const seq = ++loadSeq;
    const targetClipId = clipId;
    loading = true;
    try {
      const a = await ensure(targetClipId, seq);
      if (!a || destroyed || seq !== loadSeq || clipId !== targetClipId) return;
      if (withOthers) together.add(a);
      else {
        if (current && current !== a) current.pause();
        current = a;
      }
      a.currentTime = 0;
      await a.play();
    } catch {
      if (!destroyed && seq === loadSeq) toasts.warn('I couldn’t play that', 'Please try again.');
    } finally {
      if (!destroyed && seq === loadSeq) loading = false;
    }
  }

  $effect(() => {
    const id = clipId;
    if (loadedClipId && loadedClipId !== id) {
      loadSeq++;
      untrack(() => resetAudio());
    }
  });
  $effect(() => {
    if (playTick > 0) untrack(() => void toggle(true));
  });
  $effect(() => {
    if (audio) audio.loop = loop;
  });

  onDestroy(() => {
    destroyed = true;
    loadSeq++;
    resetAudio();
  });
</script>

<div class="al" data-testid="create-audio">
  <button
    type="button"
    class="al-btn"
    aria-label={playing ? `Stop ${title}` : `Play ${title}`}
    title={playing ? 'Stop' : 'Play'}
    disabled={loading}
    onclick={() => void toggle()}
  >
    <Icon name={playing ? 'stop' : 'play'} size={16} />
  </button>
  <div class="al-text">
    <b>{title}</b>
    {#if detail}<span>{detail}</span>{/if}
  </div>
</div>

<style>
  .al {
    display: flex;
    align-items: center;
    gap: var(--sp-3);
    padding-block: var(--sp-2);
  }
  .al-btn {
    flex: none;
    display: grid;
    place-items: center;
    inline-size: 48px;
    block-size: 48px;
    border: 0;
    border-radius: 50%;
    background: var(--accent-soft);
    color: var(--accent-text);
    cursor: pointer;
  }
  .al-btn:focus-visible {
    outline: 3px solid var(--accent-text);
    outline-offset: 2px;
  }
  .al-text {
    min-inline-size: 0;
    display: grid;
  }
  .al-text span {
    color: var(--text-dim);
    font-size: var(--fs-m);
    overflow-wrap: anywhere;
  }
</style>
