<script lang="ts">
  import * as mapi from '../../../lib/api/media';
  import type { TtsClip } from '../../../lib/api/types';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import type { TtsAudioCache } from './ttsStudioHelpers';
  import { formatAudioBytes } from './ttsPresets';
  import WaveformPlayer from './WaveformPlayer.svelte';
  import {
    compareVoiceTakesMatchedLoudness,
    computeAttainableTargetLufs,
    evaluateClipVisemeQa,
  } from './voiceQa';

  interface Props {
    clips: TtsClip[];
    selectedClip: TtsClip;
    compareClip: TtsClip | null;
    compareClipId: string | null;
    audioCache: TtsAudioCache;
    resolvedAudioUrl: string | null;
    loadingAudio: boolean;
    audioError: string | null;
    onretry: () => void;
    ondownload?: () => void;
    onexport?: () => void;
  }
  let {
    clips, selectedClip, compareClip, compareClipId = $bindable(), audioCache,
    resolvedAudioUrl, loadingAudio, audioError, onretry, ondownload, onexport,
  }: Props = $props();

  const selectedClipId = $derived(selectedClip.id);
  let compareAudioUrl = $state<string | null>(null);
  let compareRetry = $state(0);
  let compareAudioError = $state<string | null>(null);
  let targetLufs = $state<number>(-16);
  let decodedPcmByClip = $state.raw<Record<string, Float32Array>>({});
  let decodedDurationByClip = $state.raw<Record<string, number>>({});

  const otherClips = $derived(clips.filter((c) => c.id !== selectedClipId));

  $effect(() => {
    void compareRetry;
    const cid = compareClip?.id ?? null;
    if (!cid) {
      compareAudioUrl = null;
      compareAudioError = null;
      return;
    }
    const cached = audioCache.get(cid);
    if (cached) {
      compareAudioUrl = cached.url;
      compareAudioError = null;
      return;
    }
    const ac = new AbortController();
    compareAudioUrl = null;
    compareAudioError = null;
    void mapi.fetchTtsClipAudioBlob(cid, ac.signal).then(
      (blob) => {
        if (ac.signal.aborted) return;
        const entry = audioCache.put(cid, blob, selectedClipId);
        compareAudioUrl = entry.url;
      },
      (e) => {
        if (!ac.signal.aborted) compareAudioError = loadErrorText(e);
      },
    );
    return () => ac.abort();
  });

  function onClipSamples(clipId: string, samples: Float32Array, durSec: number): void {
    decodedPcmByClip = { ...decodedPcmByClip, [clipId]: samples };
    if (durSec > 0) decodedDurationByClip = { ...decodedDurationByClip, [clipId]: durSec };
  }

  const loudnessComparison = $derived.by(() => {
    if (!selectedClip || !compareClip) return null;
    const pcmA = decodedPcmByClip[selectedClip.id];
    const pcmB = decodedPcmByClip[compareClip.id];
    if (!pcmA || !pcmB || pcmA.length === 0 || pcmB.length === 0) return null;
    const takeA = { takeId: selectedClip.id, label: selectedClip.title, versionSeq: 1, samples: pcmA };
    const takeB = { takeId: compareClip.id, label: compareClip.title, versionSeq: 2, samples: pcmB };
    const attainable = computeAttainableTargetLufs(takeA, takeB, targetLufs);
    return compareVoiceTakesMatchedLoudness(takeA, takeB, attainable);
  });

  function visemeQaFor(clip: TtsClip | null) {
    if (!clip) return { words: [], coverage: null };
    const res = evaluateClipVisemeQa(clip, decodedDurationByClip[clip.id]);
    return { words: res.words, coverage: res.coverage };
  }

  const selectedVisemeQa = $derived(visemeQaFor(selectedClip));
  const compareVisemeQa = $derived(visemeQaFor(compareClip));
</script>

{#if otherClips.length > 0}
  <div class="tts-compare-bar" data-testid="tts-compare-bar">
    <label class="tts-cmp-pick">
      <span>Compare take (matched loudness)</span>
      <select
        class="input xs"
        value={compareClipId ?? ''}
        onchange={(e) => {
          const v = e.currentTarget.value;
          compareClipId = v || null;
        }}
        aria-label="Select second voice take to compare at matched loudness"
        data-testid="tts-compare-select"
      >
        <option value="">Off (single take)</option>
        {#each otherClips as oc (oc.id)}
          <option value={oc.id}>{oc.title} ({oc.voice_id})</option>
        {/each}
      </select>
    </label>
    {#if compareClip}
      <button
        type="button"
        class="btn xs ghost"
        onclick={() => (compareClipId = null)}
        data-testid="tts-compare-cancel"
      >
        Cancel compare
      </button>
    {/if}
    {#if loudnessComparison}
      <span class="mono tts-cmp-stat" data-testid="tts-loudness-summary">
        Raw Δ {loudnessComparison.rawLoudnessDiffDb.toFixed(1)} dB → Matched {loudnessComparison.attainableTargetLufs.toFixed(1)} LUFS
      </span>
    {/if}
  </div>
{/if}

{#if audioError}
  <LoadState
    what="clip audio"
    variant="compact"
    error={audioError}
    empty
    {onretry}
  />
{:else}
  <WaveformPlayer
    src={resolvedAudioUrl}
    title={compareClip ? `Take A · ${selectedClip.title}` : selectedClip.title}
    subtitle={`${selectedClip.character_name ? `${selectedClip.character_name} · ` : ''}${selectedClip.voice_id} · ${selectedClip.format.toUpperCase()} · ${formatAudioBytes(selectedClip.size_bytes)}${selectedClip.visemes?.cues?.length ? ` · ${plural(selectedClip.visemes.cues.length, 'viseme cue')}` : ''}${loadingAudio && !resolvedAudioUrl ? ' · Loading audio…' : ''}`}
    gainDb={loudnessComparison ? loudnessComparison.takeA.gainAdjustmentDb : null}
    matchedLufs={loudnessComparison ? loudnessComparison.takeA.matchedLufs : null}
    onDecodedSamples={(pcm, dur) => selectedClip && onClipSamples(selectedClip.id, pcm, dur)}
    transcriptWords={selectedVisemeQa.words}
    visemeCoverage={selectedVisemeQa.coverage}
    {ondownload}
    {onexport}
  />
{/if}

{#if compareClip}
  {#if compareAudioError}
    <LoadState what="comparison take audio" variant="compact" error={compareAudioError} empty onretry={() => compareRetry++} />
  {:else}
    <WaveformPlayer
      src={compareAudioUrl}
      title={`Take B · ${compareClip.title}`}
      subtitle={`${compareClip.character_name ? `${compareClip.character_name} · ` : ''}${compareClip.voice_id} · ${compareClip.format.toUpperCase()} · ${formatAudioBytes(compareClip.size_bytes)}`}
      gainDb={loudnessComparison ? loudnessComparison.takeB.gainAdjustmentDb : null}
      matchedLufs={loudnessComparison ? loudnessComparison.takeB.matchedLufs : null}
      onDecodedSamples={(pcm, dur) => compareClip && onClipSamples(compareClip.id, pcm, dur)}
      transcriptWords={compareVisemeQa.words}
      visemeCoverage={compareVisemeQa.coverage}
    />
  {/if}
{/if}

<style>
  .tts-compare-bar {
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 8px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface-2);
    font-size: var(--fs-xs);
  }
  .tts-cmp-pick {
    display: inline-flex;
    align-items: center;
    gap: 8px;
    color: var(--text-dim);
  }
  .tts-cmp-stat {
    margin-inline-start: auto;
    color: var(--info);
  }
</style>
