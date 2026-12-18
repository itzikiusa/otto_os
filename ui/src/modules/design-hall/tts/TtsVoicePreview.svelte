<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { previewTts } from '../../../lib/api/media';
  import type { TtsFormat, TtsProvider } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { loadErrorText } from '../../../lib/loadError';

  let { workspace, provider, voice, speed, format }: {
    workspace: string; provider: TtsProvider; voice: string; speed: number; format: TtsFormat;
  } = $props();
  const sample = 'This is a sample of my voice at your chosen speed.';
  let request: AbortController | null = null;
  let player: HTMLAudioElement | null = null;
  let active = $state(false);
  let error = $state('');

  function stop(): void {
    request?.abort();
    request = null;
    if (player) {
      player.onended = null;
      player.pause();
      URL.revokeObjectURL(player.src);
      player = null;
    }
    active = false;
  }
  onDestroy(stop);

  $effect(() => {
    void workspace;
    void provider.id;
    void voice;
    void speed;
    void format;
    untrack(() => {
      stop();
      error = '';
    });
  });

  async function preview(): Promise<void> {
    if (active) return stop();
    const current = new AbortController();
    request = current;
    active = true;
    error = '';
    if (provider.kind !== 'macos_say' && !await confirmer.ask(
      `Send “${sample}” to ${provider.name} for a voice preview? This may use provider credits. Your script stays here.`,
      { title: 'Preview using provider', confirmLabel: 'Send sample' },
    )) {
      if (request === current) stop();
      return;
    }
    if (current.signal.aborted || request !== current) return;
    try {
      const blob = await previewTts({ workspace_id: workspace, provider_id: provider.id, voice_id: voice, speed, format, text: sample }, current.signal);
      if (current.signal.aborted || request !== current) return;
      const blobUrl = URL.createObjectURL(blob);
      try {
        player = new Audio(blobUrl);
      } catch (audioErr) {
        URL.revokeObjectURL(blobUrl);
        throw audioErr;
      }
      player.onended = stop;
      await player.play();
    } catch (e) {
      if (current.signal.aborted || request !== current) return;
      stop();
      error = loadErrorText(e);
    }
  }
</script>

<button type="button" class="btn small" onclick={preview}>{active ? 'Stop preview' : 'Preview voice'}</button>
<span class="preview-error" aria-live="polite">{error ? 'Couldn’t play sample. ' + error : ''}</span>

<style>
  .preview-error { color: var(--danger); overflow-wrap: anywhere; }
  .preview-error:empty { display: none; }
</style>
