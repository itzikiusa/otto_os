<script lang="ts">
  // Presets and generated clips list pane extracted from TtsStudioPage.svelte.
  import { plural } from '../../../lib/plural';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import ListPane from '../../../lib/components/side/ListPane.svelte';
  import SideRow from '../../../lib/components/side/SideRow.svelte';
  import SideSection from '../../../lib/components/side/SideSection.svelte';
  import type { TtsClip } from '../../../lib/api/types';
  import { formatAudioBytes, formatDurationMs, type CharacterVoicePreset } from './ttsPresets';

  interface Props {
    presets: CharacterVoicePreset[];
    missing: Set<string>;
    activePresetId: string | null;
    clips: TtsClip[];
    selectedClipId: string | null;
    canEdit: boolean;
    hasMoreClips: boolean;
    loadingMoreClips: boolean;
    onSavePreset: () => void;
    onSelectPreset: (p: CharacterVoicePreset) => void;
    onSelectClip: (clip: TtsClip) => void;
    onDeleteClip: (clip: TtsClip) => void;
    onLoadOlder: () => void;
  }
  let {
    presets,
    missing,
    activePresetId,
    clips,
    selectedClipId,
    canEdit,
    hasMoreClips,
    loadingMoreClips,
    onSavePreset,
    onSelectPreset,
    onSelectClip,
    onDeleteClip,
    onLoadOlder,
  }: Props = $props();
</script>

<ListPane primary={{ icon: 'plus', label: 'Save current voice as character preset', onclick: onSavePreset }} testid="tts-rail">
  <SideSection title="Character presets" count={presets.length || null}>
    {#each presets as p (p.id)}
      <SideRow icon="user" title={p.name} meta="{p.voice_id} · {missing.has(p.id) ? 'Unavailable' : p.speed + '×'}" selected={activePresetId === p.id} onclick={() => onSelectPreset(p)} />
    {:else}
      <p class="tts-none">Save the current voice as a preset with ＋.</p>
    {/each}
  </SideSection>
  <SideSection title="Generated clips" count={clips.length}>
    {#if clips.length === 0}
      <EmptyState variant="panel" icon="volume" title="No voice clips yet" body={canEdit ? 'Enter dialogue in the editor and click Generate speech.' : 'Saved clips will appear here.'} />
    {:else}
      <div class="tts-clips" data-testid="tts-clip-history">
        {#each clips as clip (clip.id)}
          <SideRow
            icon="volume"
            title={clip.title}
            meta="{clip.character_name ? `${clip.character_name} · ` : ''}{clip.voice_id} · {clip.format.toUpperCase()} · {formatDurationMs(clip.duration_ms)} · {formatAudioBytes(clip.size_bytes)}{clip.visemes?.cues?.length ? ` · ${plural(clip.visemes.cues.length, 'viseme')}` : ''}"
            tip={clip.exported_path ? `Exported to ${clip.exported_path}` : undefined}
            selected={selectedClipId === clip.id}
            menu={canEdit ? () => [{ label: 'Delete clip…', icon: 'trash', danger: true, action: () => onDeleteClip(clip) }] : undefined}
            onclick={() => onSelectClip(clip)}
          />
        {/each}
        {#if hasMoreClips}
          <div class="tts-more">
            <button type="button" class="btn small ghost" disabled={loadingMoreClips} onclick={onLoadOlder} data-testid="tts-load-older">
              {loadingMoreClips ? 'Loading clips…' : 'Load older clips'}
            </button>
          </div>
        {/if}
      </div>
    {/if}
  </SideSection>
</ListPane>

<style>
  .tts-clips {
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .tts-more {
    display: flex;
    justify-content: center;
    padding-block: 6px;
  }
  .tts-none {
    margin: 0;
    padding-block: 4px;
    padding-inline: 8px;
    font-size: var(--fs-s);
    color: var(--text-dim);
  }
</style>
