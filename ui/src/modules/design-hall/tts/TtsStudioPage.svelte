<script lang="ts">
  // Built-in Voice / TTS Studio (`#/design/tts`) in Design Hall:
  // macOS Built-in Voices out-of-the-box + extensible HTTP TTS providers,
  // character voice presets for game NPCs/narrator, dialogue script batch
  // synthesis, interactive waveform player, clip history, and 1-click export to workspace.
  import { onDestroy, untrack } from 'svelte'; import { formatNumber } from '../../../lib/intlCache';
  import { voiceDraft } from './voiceDraft';
  import { announceShown } from '../../../lib/announce.svelte';
  import ListDetail from '../../../lib/components/side/ListDetail.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import PageBody from '../../../lib/components/PageBody.svelte';
  import PageHeader from '../../../lib/components/PageHeader.svelte';
  import ProductModeTabs from '../../../lib/components/ProductModeTabs.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { downloadBlob } from '../../../lib/downloadBlob';
  import { loadErrorText } from '../../../lib/loadError';
  import { plural } from '../../../lib/plural';
  import { auth } from '../../../lib/stores/auth.svelte';
  import { canEditAudio } from '../../../lib/design/audioAccess';
  import { keyboard } from '../../../lib/stores/keyboard.svelte';
  import { ws } from '../../../lib/stores/workspace.svelte';
  import { keepIfSame } from '../../../lib/quietRead';
  import { useResourceSync } from '../../../lib/resourceSync.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { toastError } from '../../../lib/toastError';
  import * as mapi from '../../../lib/api/media';
  import type { TtsClip, TtsFormat, TtsProvider, TtsVoice } from '../../../lib/api/types';
  import WorkspaceExportModal from '../studio3d/WorkspaceExportModal.svelte';
  import TtsProviderManagerModal from './TtsProviderManagerModal.svelte';
  import TtsFields from './TtsFields.svelte';
  import TtsBatchFeedback from './TtsBatchFeedback.svelte';
  import TtsVoicesSidebar from './TtsVoicesSidebar.svelte';
  import TtsVoicePreview from './TtsVoicePreview.svelte';
  import WaveformPlayer from './WaveformPlayer.svelte';
  import {
    formatAudioBytes,
    formatDurationMs,
    loadCharacterPresets,
    parseDialogueScript,
    saveCharacterPresets,
    resolveVoiceId,
    slugifyClipName,
    uniqueVoices,
    type CharacterVoicePreset,
  } from './ttsPresets';
  import {
    CLIP_PAGE,
    MAX_CLIPS,
    TtsAudioCache,
    executeBatchSynthesis, mergeClips, outstandingLines,
    voiceReadiness,
    resolveSpeakers,
    type DialogueLine,
    type FailedBatchLine,
  } from './ttsStudioHelpers';

  const canEdit = $derived(canEditAudio());
  const canAdmin = $derived(auth.can('product', 'admin'));
  const wsId = $derived(ws.currentId);

  let providers = $state.raw<TtsProvider[]>([]);
  let voices = $state.raw<TtsVoice[]>([]);
  let clips = $state.raw<TtsClip[]>([]);
  let loadingInit = $state(true);
  let loadingVoices = $state(false);
  let voicesError = $state<string | null>(null);
  let initError = $state<string | null>(null);
  let manageOpen = $state(false);
  let exportClip = $state<TtsClip | null>(null);

  const { initial, remember } = untrack(() => voiceDraft(JSON.stringify([auth.realUser?.id, auth.me?.id, ws.currentId])));
  let providerId = $state<string>(initial?.providerId ?? 'macos-say');
  let voiceId = $state<string>(initial?.voiceId ?? 'Samantha');
  let speed = $state<number>(initial?.speed ?? 1.0);
  let format = $state<TtsFormat>(initial?.format ?? 'wav');
  let title = $state(initial?.title ?? '');
  let characterName = $state(initial?.characterName ?? '');
  let scriptText = $state(initial?.scriptText ?? '');
  let batchMode = $state(initial?.batchMode ?? false);
  let generating = $state(false);
  let batchProgress = $state<{ done: number; total: number } | null>(null);
  let batchStopping = $state(false);
  let batchStopRequested = false;
  let stoppedBatchLines = $state.raw<DialogueLine[]>([]);

  // Character voice presets
  let presets = $state.raw<CharacterVoicePreset[]>([]);
  // A phone shows the editor first; "‹ Voices" goes to the presets and clips.
  let phoneOpen = $state(true);
  let activePresetId = $state<string | null>(initial?.activePresetId ?? null);

  // Active clip audio playback (LRU blob URL cache + resolved clip ID binding — Codex UX #97)
  const audioCache = new TtsAudioCache();
  let selectedClipId = $state<string | null>(null);
  let loadedClipId = $state<string | null>(null);
  let activeAudioUrl = $state<string | null>(null);
  let activeAudioBlob = $state<Blob | null>(null);
  let loadingAudio = $state(false);
  let audioError = $state<string | null>(null);
  let clipLimit = $state(CLIP_PAGE);
  let hasMoreClips = $state(false);
  let loadingMoreClips = $state(false);
  let failedBatchLines = $state.raw<FailedBatchLine[]>([]);
  let batchSummary = $state<{ ok: number; failed: number } | null>(null);
  let audioSeq = 0;
  let audioAbort: AbortController | null = null;
  // Bumped per load, so a late answer for a previous workspace/provider is dropped.
  let loadSeq = 0;
  let voiceSeq = 0;
  let voicesRev = $state(0); // the voice list must be read again

  const activeProvider = $derived(providers.find((p) => p.id === providerId) ?? null);
  const supportedFormats = $derived<TtsFormat[]>(activeProvider?.supported_formats?.length ? activeProvider.supported_formats : ['wav', 'm4a', 'aiff']);
  const selectedClip = $derived(clips.find((c) => c.id === selectedClipId) ?? null);
  const resolvedAudioUrl = $derived(selectedClip && loadedClipId === selectedClip.id ? activeAudioUrl : null);
  const resolvedAudioBlob = $derived(selectedClip && loadedClipId === selectedClip.id ? activeAudioBlob : null);
  const parsedLines = $derived(batchMode ? parseDialogueScript(scriptText) : []);

  const { providerById, activeProviderIssue, missing, selectedPreset, missingSpeaker, voiceIssue, blockingProviderIssue } =
    $derived(voiceReadiness(providers, activeProvider, providerId, voices, voiceId, loadingVoices, presets, activePresetId, parsedLines, batchMode));
  const canPreview = $derived(canEdit && !generating && !loadingVoices && !!voiceId && !activeProviderIssue);

  function clearActiveAudio(): void {
    loadedClipId = null;
    activeAudioUrl = null;
    activeAudioBlob = null;
    audioError = null;
    loadingAudio = false;
  }

  function clearAudioCache(): void {
    audioCache.clear();
    clearActiveAudio();
  }

  // A load still in flight answers a page that is gone: drop it (no blob URL to leak, no toast).
  let disposed = false;
  onDestroy(() => {
    disposed = true;
    remember({ providerId, voiceId: pendingPresetVoice ?? voiceId, speed, format, title, characterName, scriptText, batchMode, activePresetId });
    loadSeq++;
    voiceSeq++;
    audioSeq++;
    audioAbort?.abort();
    clearAudioCache();
  });

  let pendingPresetVoice: string | null = initial?.voiceId ?? null;
  let presetProvider = initial?.providerId ?? '';

  async function loadAll(targetWsId: string | null = wsId): Promise<void> {
    const my = ++loadSeq;
    const before = clips;
    loadingMoreClips = false;
    loadingInit = true;
    initError = null;
    try {
      const ps = await mapi.listTtsProviders();
      if (my !== loadSeq) return;
      if (providers.length && voiceId) { pendingPresetVoice = voiceId; presetProvider = providerId; }
      providers = ps; voicesRev += 1;
      if (!ps.some((p) => p.id === providerId)) {
        const ready = ps.find((p) => p.enabled && p.ready) ?? ps[0];
        // Never silently route a resumed script to a different provider.
        if (initial || scriptText) { providerId = ''; voiceId = ''; pendingPresetVoice = null; }
        else if (ready) providerId = ready.id;
      }
      if (targetWsId) {
        clipLimit = CLIP_PAGE;
        const list = await mapi.listTtsClips({ workspace_id: targetWsId, limit: CLIP_PAGE });
        if (my !== loadSeq) return;
        clips = mergeClips(before, clips, list);
        hasMoreClips = list.length >= CLIP_PAGE && CLIP_PAGE < MAX_CLIPS;
        if (!clips.some(c => c.id === selectedClipId)) {
          if (clips[0]) void selectClip(clips[0]);
          else { selectedClipId = null; clearActiveAudio(); }
        }
      }
    } catch (e) {
      if (my === loadSeq) initError = loadErrorText(e);
    } finally {
      if (my === loadSeq) loadingInit = false;
    }
  }

  // Clips made or deleted, and providers set up, elsewhere. The script, the
  // chosen voice and what is playing stay.
  useResourceSync({ kinds: ['media_clip', 'media_provider'], refetch: sync });
  async function sync(): Promise<void> {
    const my = loadSeq, before = clips, limit = clipLimit, id = wsId;
    const [ps, list] = await Promise.all([mapi.listTtsProviders(), id ? mapi.listTtsClips({ workspace_id: id, limit }) : []]);
    if (disposed || my !== loadSeq || limit !== clipLimit || wsId !== id) return;
    const changed = JSON.stringify(ps.find((p) => p.id === providerId)) !== JSON.stringify(activeProvider ?? undefined);
    providers = keepIfSame(providers, ps);
    if (changed) { if (voiceId) { pendingPresetVoice = voiceId; presetProvider = providerId; } voicesRev += 1; }
    clips = keepIfSame(clips, mergeClips(before, clips, list));
    hasMoreClips = list.length >= limit && limit < MAX_CLIPS;
    if (selectedClipId && !clips.some((c) => c.id === selectedClipId)) { selectedClipId = null; clearActiveAudio(); }
    if (!selectedClipId && clips[0]) void selectClip(clips[0]);
  }

  async function loadOlderClips(): Promise<void> {
    const targetWsId = wsId;
    if (!targetWsId || loadingMoreClips || !hasMoreClips) return;
    const my = loadSeq, before = clips;
    const nextLimit = Math.min(MAX_CLIPS, clipLimit + CLIP_PAGE);
    loadingMoreClips = true;
    try {
      const list = await mapi.listTtsClips({ workspace_id: targetWsId, limit: nextLimit });
      if (my !== loadSeq || wsId !== targetWsId) return;
      clips = mergeClips(before, clips, list, true);
      clipLimit = nextLimit;
      hasMoreClips = list.length >= nextLimit && nextLimit < MAX_CLIPS;
    } catch (e) {
      if (my === loadSeq) toastError('Couldn’t load older clips', e);
    } finally {
      if (my === loadSeq) loadingMoreClips = false;
    }
  }

  async function loadVoices(pid: string): Promise<void> {
    const my = ++voiceSeq;
    if (presetProvider !== pid) pendingPresetVoice = null;
    voicesError = null; voices = []; voiceId = '';
    if (!pid || activeProviderIssue) { loadingVoices = false; pendingPresetVoice = null; return; }
    loadingVoices = true;
    try {
      const list = uniqueVoices(await mapi.listTtsVoices(pid));
      if (my !== voiceSeq) return;
      voices = list;
      const preferredVoice = pendingPresetVoice;
      pendingPresetVoice = null;
      if (!list.length) voiceId = preferredVoice ?? activeProvider?.default_voice ?? '';
      else {
        voiceId = preferredVoice !== null ? resolveVoiceId(list, preferredVoice) ?? '' : resolveVoiceId(list, activeProvider?.default_voice) ?? list[0].id;
      }
    } catch (e) {
      if (my !== voiceSeq) return;
      voices = []; voiceId = ''; voicesError = loadErrorText(e);
    } finally {
      if (my === voiceSeq) loadingVoices = false;
    }
  }

  $effect(() => {
    const id = wsId;
    untrack(() => {
      // DesignHallPage keys the whole editor by user and workspace.
      presets = loadCharacterPresets(id);
      void loadAll(id);
    });
  });

  $effect(() => {
    void scriptText;
    void batchMode;
    untrack(() => {
      if (failedBatchLines.length > 0 || stoppedBatchLines.length > 0 || batchSummary) {
        failedBatchLines = [];
        stoppedBatchLines = [];
        batchSummary = null;
      }
    });
  });

  const hasProviders = $derived(providers.length > 0);
  $effect(() => {
    const pid = providerId;
    void voicesRev;
    if (!pid || !hasProviders) return;
    untrack(() => {
      if (!supportedFormats.includes(format)) format = supportedFormats[0] ?? 'wav';
      void loadVoices(pid);
    });
  });

  async function selectClip(clip: TtsClip): Promise<void> {
    selectedClipId = clip.id;
    const my = ++audioSeq;
    audioAbort?.abort();
    audioAbort = null;
    audioError = null;
    const cached = audioCache.get(clip.id);
    if (cached) {
      loadedClipId = clip.id;
      activeAudioBlob = cached.blob;
      activeAudioUrl = cached.url;
      loadingAudio = false;
      return;
    }
    const ac = (audioAbort = new AbortController());
    loadingAudio = true;
    try {
      const blob = await mapi.fetchTtsClipAudioBlob(clip.id, ac.signal);
      if (my !== audioSeq || selectedClipId !== clip.id || ac.signal.aborted) return;
      const entry = audioCache.put(clip.id, blob, selectedClipId);
      loadedClipId = clip.id;
      activeAudioBlob = entry.blob;
      activeAudioUrl = entry.url;
      audioError = null;
    } catch (e) {
      if (ac.signal.aborted || (e instanceof Error && e.name === 'AbortError')) return;
      if (my === audioSeq && selectedClipId === clip.id) {
        loadedClipId = null;
        activeAudioBlob = null;
        activeAudioUrl = null;
        audioError = loadErrorText(e);
      }
    } finally {
      if (audioAbort === ac) audioAbort = null;
      if (my === audioSeq) loadingAudio = false;
    }
  }

  function applyPreset(p: CharacterVoicePreset): void {
    activePresetId = p.id;
    characterName = p.name;
    const pr = providerById.get(p.provider_id);
    if (pr) {
      if (providerId !== p.provider_id || loadingVoices) {
        presetProvider = p.provider_id;
        pendingPresetVoice = p.voice_id;
        providerId = p.provider_id;
      } else {
        voiceId = voices.length ? resolveVoiceId(voices, p.voice_id) ?? '' : p.voice_id;
      }
      if (!pr.enabled || !pr.ready) {
        toasts.warn(`Preset provider “${pr.name}” isn’t ready`, pr.status_detail || 'Configure or enable it in Providers before generating.');
      }
    } else {
      toasts.warn('Preset provider not found', `“${p.provider_id}” is no longer configured — using ${activeProvider?.name ?? providerId}.`);
      voiceId = resolveVoiceId(voices, p.voice_id) ?? '';
    }
    speed = p.speed;
    format = p.format;
  }

  async function saveCurrentAsPreset(): Promise<void> {
    if (!voiceId || activeProviderIssue) { toasts.warn('Choose an available voice first'); return; }
    const name = await confirmer.promptText('Name this game character or narrator preset.', {
      title: 'Save character preset',
      confirmLabel: 'Save preset',
      initial: characterName || '',
      placeholder: 'Tavern Keeper',
    });
    if (!name || disposed) return;
    const id = slugifyClipName(name, `preset_${Date.now()}`);
    const next: CharacterVoicePreset = { id, name, role: 'Custom character voice', provider_id: providerId, voice_id: voiceId, speed, format, style_notes: '' };
    const updated = [...presets.filter((p) => p.id !== id), next];
    if (!saveCharacterPresets(wsId, updated)) {
      toasts.warn('Couldn’t save the preset', 'Check the active workspace and available browser storage.');
      return;
    }
    presets = updated;
    activePresetId = id;
    characterName = name;
    toasts.success('Saved character preset', name);
  }

  function requestBatchStop(): void {
    if (!generating || !batchProgress) return;
    batchStopRequested = true;
    batchStopping = true;
  }

  function addClip(clip: TtsClip): void {
    clips = [clip, ...clips.filter(c => c.id !== clip.id)];
  }

  async function runBatchLines(ws: string, lines: DialogueLine[]): Promise<void> {
    batchStopRequested = false;
    batchStopping = false;
    const current = () => !disposed && wsId === ws;
    const text = scriptText;
    const settings = { providerId, voiceId, speed, format, characterName, providerById };
    let resolved;
    try {
      resolved = await resolveSpeakers(lines, presets, providerId, voices);
    } catch (e) {
      if (current()) toastError('Couldn’t verify the dialogue voices', e);
      return;
    }
    if (!current()) return;
    const { okCount, failed, remaining, stopped, last } = await executeBatchSynthesis({
      workspaceId: ws,
      lines,
      presets: resolved,
      ...settings,
      isCurrentWorkspace: current,
      shouldStop: () => batchStopRequested,
      onClip: addClip,
      onProgress: (done, total) => (batchProgress = { done, total }),
    });
    batchStopping = false;
    if (!current() || text !== scriptText || !batchMode) return;
    const pending = outstandingLines(lines, failedBatchLines, stoppedBatchLines, failed, remaining);
    failedBatchLines = pending.failed;
    stoppedBatchLines = pending.paused;
    batchSummary = { ok: (batchSummary?.ok ?? 0) + okCount, failed: failedBatchLines.length };
    if (last) void selectClip(last);
    if (stopped) {
      toasts.info('Dialogue batch paused', `${plural(okCount, 'clip')} generated · ${plural(remaining.length, 'line')} remaining.`);
    } else if (failed.length === 0 && okCount > 0) {
      toasts.success('Generated voice clips', plural(okCount, 'voice clip'));
    } else if (okCount > 0 && failed.length > 0) {
      toasts.warn('Dialogue script partially generated', `${plural(okCount, 'clip')} succeeded, ${plural(failed.length, 'line')} failed — use Retry remaining.`);
    } else if (failed.length > 0) {
      toasts.error('Couldn’t generate dialogue lines', failed[0].error);
    }
  }

  async function resumeBatch(lines: DialogueLine[]): Promise<void> {
    const ws = wsId;
    if (!ws || generating || !lines.length) return;
    generating = true;
    try {
      await runBatchLines(ws, lines);
    } finally {
      generating = false;
      batchProgress = null;
    }
  }

  async function synthesizeOne(): Promise<void> {
    const ws = wsId;
    if (!ws) {
      toasts.warn('Pick a workspace first', 'Generated voice clips belong to the active workspace.');
      return;
    }
    if (blockingProviderIssue) {
      toasts.warn('Provider isn’t ready', blockingProviderIssue);
      return;
    }
    if (loadingVoices || (!batchMode && !voiceId)) {
      toasts.warn('Voice not ready', 'Wait for this provider’s voices to finish loading before generating.');
      return;
    }
    const text = scriptText.trim();
    if (!text || generating) return;
    generating = true;
    failedBatchLines = [];
    stoppedBatchLines = [];
    batchSummary = null;
    try {
      if (batchMode) {
        const lines = parseDialogueScript(text);
        if (lines.length === 0) {
          toasts.warn('No dialogue lines found', 'Write lines as CHARACTER: Dialogue text.');
          return;
        }
        await runBatchLines(ws, lines);
      } else {
        const clip = await mapi.synthesizeTts({
          workspace_id: ws,
          provider_id: providerId,
          voice_id: voiceId,
          text,
          speed,
          format,
          title: title.trim() || Array.from(text).slice(0, 48).join(''),
          character_name: characterName.trim() || null,
        });
        if (disposed || wsId !== ws) return;
        addClip(clip);
        await selectClip(clip);
        if (!disposed) toasts.success('Voice clip generated', clip.title);
      }
    } catch (e) {
      if (!disposed) toastError('Couldn’t generate speech', e);
    } finally {
      generating = false;
      batchProgress = null;
    }
  }

  const deletingIds = new Set<string>();
  async function deleteClip(clip: TtsClip): Promise<void> {
    if ((typeof deletingIds !== 'undefined' && deletingIds.has(clip.id)) || disposed) return;
    const ok = await confirmer.ask(`Delete “${clip.title}”? This removes the saved audio clip.`, { title: 'Delete audio clip', confirmLabel: 'Delete', danger: true });
    if (!ok || disposed || (typeof deletingIds !== 'undefined' && deletingIds.has(clip.id))) return;
    if (typeof deletingIds !== 'undefined') deletingIds.add(clip.id);
    try {
      await mapi.deleteTtsClip(clip.id);
      if (disposed) return;
      clips = clips.filter((c) => c.id !== clip.id);
      audioCache.delete(clip.id);
      if (selectedClipId === clip.id) { selectedClipId = null; clearActiveAudio(); }
      toasts.success('Deleted clip', clip.title);
    } catch (e) {
      if (!disposed) toastError('Couldn’t delete the clip', e);
    } finally { if (typeof deletingIds !== 'undefined') deletingIds.delete(clip.id); }
  }

  // Keyboard up over the script field: keep the counter and Generate in view under it
  // (Chrome scrolls only the field itself into view, after its own resize).
  let ebarEl = $state<HTMLElement | null>(null);
  function showGenerate(): void {
    if (keyboard.open && document.activeElement?.id === 'tts-script') ebarEl?.scrollIntoView({ block: 'nearest' });
  }
  $effect(() => {
    if (!keyboard.open) return;
    const t = setTimeout(showGenerate, 350);
    return () => clearTimeout(t);
  });

  function downloadSelected(): void {
    if (!selectedClip || !resolvedAudioBlob) return;
    const stem = slugifyClipName(selectedClip.title);
    downloadBlob(resolvedAudioBlob, `${stem}.${selectedClip.format}`);
  }
</script>

<div class="tts-page" data-testid="tts-studio-page">
  <PageHeader title="Design Hall" subtitle={canEdit ? 'Game dialogue, character voices and narration' : 'Read only · Generating speech needs Product edit access and workspace Editor access.'} tabsPlacement="start">
    {#snippet tabs()}
      <ProductModeTabs active="voice" />
    {/snippet}
    {#snippet actions()}
      <button type="button" class="btn small" onclick={() => (manageOpen = true)} data-testid="tts-manage-providers">
        <Icon name="gear" size={12} /> Providers
      </button>
    {/snippet}
  </PageHeader>

  <PageBody fill padded={false}>
    <LoadState what="Voice Studio" loading={loadingInit} error={initError} empty={providers.length === 0} onretry={() => void loadAll()}>
      <ListDetail module="design" pane="voice" name="Voices" open={phoneOpen} onback={() => (phoneOpen = false)} testid="tts-grid">
        {#snippet list()}
          <TtsVoicesSidebar
            {presets}
            {missing}
            {activePresetId}
            {clips}
            {selectedClipId}
            {canEdit}
            {hasMoreClips}
            {loadingMoreClips}
            onSavePreset={() => void saveCurrentAsPreset()}
            onSelectPreset={(p) => { applyPreset(p); phoneOpen = true; }}
            onSelectClip={(clip) => { void selectClip(clip); phoneOpen = true; }}
            onDeleteClip={(clip) => void deleteClip(clip)}
            onLoadOlder={() => void loadOlderClips()}
          />
        {/snippet}

        <section class="tts-main" aria-label="Voice synthesis editor">
          <TtsFields
            {providers}
            {voices}
            {loadingVoices}
            {voicesError}
            onretryvoices={() => void loadVoices(providerId)}
            {supportedFormats}
            bind:providerId
            bind:voiceId
            bind:characterName
            bind:title
            bind:speed
            bind:format
          />

          {#if blockingProviderIssue}
            <div class="tts-warn" use:announceShown={blockingProviderIssue} data-testid="tts-provider-issue">
              <Icon name="warning" size={13} />
              <span>{blockingProviderIssue}</span>
              {#if missingSpeaker && !voiceIssue && voiceId && selectedPreset?.id === missingSpeaker.id}
                <button type="button" class="btn small" onclick={saveCurrentAsPreset}>Save replacement…</button>
              {:else if !voiceIssue && !missingSpeaker}
                <button type="button" class="btn small ghost" onclick={() => (manageOpen = true)}>Manage providers…</button>
              {/if}
            </div>
          {/if}

          <div class="tts-editor">
            <div class="tts-shead">
              <label class="k" for="tts-script">Dialogue / narration script</label>
              <label class="tts-check">
                <input type="checkbox" bind:checked={batchMode} />
                <span>Script mode (CHARACTER: line)</span>
              </label>
            </div>
            <textarea
              id="tts-script"
              class="input"
              dir="auto"
              rows="6"
              maxlength="10000"
              bind:value={scriptText}
              oninput={showGenerate}
              placeholder={batchMode
                ? 'Narrator: Beyond the northern ridge lies the sunken forge.\nHero: Keep your lantern lit — something moves in the mist.'
                : 'Enter dialogue, NPC barks, or narration to synthesize…'}
              data-testid="tts-script-input"
            ></textarea>
            <div class="tts-ebar" bind:this={ebarEl}>
              <span class="tts-dim">
                {#if batchProgress}
                  Generating line {batchProgress.done} of {batchProgress.total}…
                {:else if batchMode}
                  {plural(parsedLines.length, 'dialogue line')} ready · matches Character Presets automatically
                {:else}
                  {activeProvider && !blockingProviderIssue && !loadingVoices && voiceId ? activeProvider.name + ' ready · ' : ''}{formatNumber(scriptText.length)} / 10,000 chars
                {/if}
              </span>
              {#if !batchMode && activeProvider && wsId && canPreview}
                {#key JSON.stringify([wsId, providerId, voiceId, speed, format])}
                  <TtsVoicePreview workspace={wsId} provider={activeProvider} voice={voiceId} {speed} {format} />
                {/key}
              {/if}
              {#if batchProgress}
                <button type="button" class="btn" disabled={batchStopping} onclick={requestBatchStop} data-testid="tts-batch-stop">
                  {batchStopping ? 'Stopping…' : 'Stop after current line'}
                </button>
              {/if}
              <button type="button" class="btn primary"
                disabled={!canEdit || !wsId || !scriptText.trim() || generating || loadingVoices || (!batchMode && !voiceId) || !!blockingProviderIssue}
                onclick={() => void synthesizeOne()}
                data-testid="tts-generate-btn"
              >
                <Icon name="volume" size={13} />
                {generating ? 'Synthesizing…' : batchMode ? `Generate ${plural(parsedLines.length, 'line')}` : 'Generate speech'}
              </button>
            </div>
            <TtsBatchFeedback
              stoppedLines={stoppedBatchLines}
              failedLines={failedBatchLines}
              {batchSummary}
              generating={generating || !canEdit}
              onResume={() => void resumeBatch(stoppedBatchLines)}
              onRetryFailed={() => void resumeBatch(failedBatchLines.map(f => f.line))}
            />
          </div>

          {#if selectedClip}
            {#if audioError}
              <LoadState
                what="clip audio"
                variant="compact"
                error={audioError}
                empty
                onretry={() => selectedClip && void selectClip(selectedClip)}
              />
            {:else}
              <WaveformPlayer
                src={resolvedAudioUrl}
                title={selectedClip.title}
                subtitle={`${selectedClip.character_name ? `${selectedClip.character_name} · ` : ''}${selectedClip.voice_id} · ${selectedClip.format.toUpperCase()} · ${formatAudioBytes(selectedClip.size_bytes)}${selectedClip.visemes?.cues?.length ? ` · ${plural(selectedClip.visemes.cues.length, 'viseme cue')}` : ''}${loadingAudio && !resolvedAudioUrl ? ' · Loading audio…' : ''}`}
                ondownload={resolvedAudioBlob ? downloadSelected : undefined}
                onexport={canEdit ? () => (exportClip = selectedClip) : undefined}
              />
            {/if}
          {/if}
        </section>
      </ListDetail>
    </LoadState>
  </PageBody>
</div>

{#if manageOpen}
  <TtsProviderManagerModal {canAdmin} onclose={() => (manageOpen = false)} onchanged={() => void loadAll()} />
{/if}

{#if exportClip && canEdit}
  {@const c = exportClip}
  <WorkspaceExportModal
    title="Export audio clip to workspace"
    defaultPath={`assets/audio/${slugifyClipName(c.character_name ? `${c.character_name}_${c.title}` : c.title)}.${c.format}`}
    hint="Writes the audio file safely inside the active workspace root."
    onexport={(rel, overwrite) => mapi.exportTtsClipToWorkspace(c.id, { relative_path: rel, overwrite })}
    onexported={(resp) => {
      clips = clips.map((row) => (row.id === c.id ? { ...row, exported_path: resp.path } : row));
    }}
    onclose={() => (exportClip = null)}
  />
{/if}

<style>
  .tts-page {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
    container-type: inline-size;
  }
  /* Main TTS editor surface; sidebar styles live in TtsVoicesSidebar.svelte. */
  .tts-warn {
    display: flex;
    align-items: center;
    gap: 8px;
    flex-wrap: wrap;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    background: var(--warning-soft);
    color: var(--warning);
    font-size: var(--fs-s);
  }
  .tts-main {
    container: tts-main / inline-size;
    flex: 1;
    min-block-size: 0;
    min-inline-size: 0;
    padding: 16px 20px;
    display: flex;
    flex-direction: column;
    gap: 14px;
    overflow-y: auto;
  }
  .tts-editor {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .tts-editor textarea {
    inline-size: 100%;
    padding: 10px 12px;
    border-radius: var(--radius-m);
  }
  /* Keyboard up: a shorter field, so it and Generate fit the strip of screen left, with a
     few pixels between Generate and the keyboard. */
  :global(html[data-kb='open']) .tts-editor textarea {
    max-block-size: max(72px, calc(var(--app-h, 100vh) * 0.3));
  }
  .tts-ebar {
    scroll-margin-block-end: 6px;
  }
  /* Only a short strip left over the keyboard: the label row steps aside; on a wide one (a
     phone on its side keeps ~70 px) the field and its counter + Generate sit side by side. */
  :global(html[data-kb-short]) .tts-main {
    padding-block: 4px;
  }
  :global(html[data-kb-short]) .tts-editor .tts-shead {
    display: none;
  }
  @container tts-main (min-width: 560px) {
    :global(html[data-kb-short]) .tts-editor {
      display: grid;
      grid-template-columns: minmax(0, 1fr) auto;
      align-items: end;
      gap: 2px 8px;
    }
    :global(html[data-kb-short]) .tts-editor textarea {
      max-block-size: calc(var(--app-h, 100vh) - 14px);
    }
    :global(html[data-kb-short]) .tts-ebar {
      flex-direction: column;
      align-items: end;
      gap: 2px;
      scroll-margin-block-end: 0;
    }
  }
  .tts-ebar {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    flex-wrap: wrap;
  }
  .tts-dim {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .tts-check {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-s);
    color: var(--text-dim);
    cursor: pointer;
  }
  @container tts-main (max-width: 560px) {
    .tts-main {
      padding-block: 12px;
      padding-inline: 14px;
    }
  }
  @media (pointer: coarse) {
    .tts-page :global(.input:not(textarea)) {
      block-size: 40px;
    }
    .tts-editor textarea {
      resize: none;
    }
    .tts-check {
      min-block-size: 40px;
    }
    .tts-check input {
      inline-size: 20px;
      block-size: 20px;
    }
    .tts-page :global(.btn) {
      min-block-size: 40px;
    }
    .tts-page :global(.icon-btn) {
      min-inline-size: 40px;
      min-block-size: 40px;
    }
  }
</style>
