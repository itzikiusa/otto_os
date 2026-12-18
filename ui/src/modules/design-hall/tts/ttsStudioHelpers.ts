// Audio blob LRU cache, provider readiness checks, and batch synthesis runner for TtsStudioPage.
import * as mapi from '../../../lib/api/media';
import { loadErrorText } from '../../../lib/loadError';
import type { TtsClip, TtsFormat, TtsProvider, TtsVoice } from '../../../lib/api/types';
import { matchPresetByCharacter, parseDialogueScript, resolveVoiceId, type CharacterVoicePreset } from './ttsPresets';

export const CLIP_PAGE = 50;
export const MAX_CLIPS = 200; // otto-media list_tts_clips clamps the requested limit.
export const MAX_AUDIO_CACHE = 12;
export const MAX_AUDIO_CACHE_BYTES = 32 * 1024 * 1024;

export type DialogueLine = ReturnType<typeof parseDialogueScript>[number];
export interface FailedBatchLine {
  line: DialogueLine;
  error: string;
}

export interface AudioCacheEntry {
  url: string;
  blob: Blob;
  bytes: number;
}

/** Small byte- and count-bounded LRU cache of object URLs for TTS clip audio blobs. */
export class TtsAudioCache {
  private map = new Map<string, AudioCacheEntry>();
  private totalBytes = 0;
  private maxBytes: number;

  constructor(maxBytes = MAX_AUDIO_CACHE_BYTES) {
    this.maxBytes = maxBytes;
  }

  get cachedBytes(): number {
    return this.totalBytes;
  }

  get size(): number {
    return this.map.size;
  }

  get(clipId: string): AudioCacheEntry | undefined {
    const cached = this.map.get(clipId);
    if (!cached) return undefined;
    // Touch LRU order.
    this.map.delete(clipId);
    this.map.set(clipId, cached);
    return cached;
  }

  put(clipId: string, blob: Blob, pinnedId: string | null): AudioCacheEntry {
    const existing = this.map.get(clipId);
    if (existing) {
      this.map.delete(clipId);
      this.totalBytes = Math.max(0, this.totalBytes - existing.bytes);
      URL.revokeObjectURL(existing.url);
    }
    const bytes = blob.size || 0;
    const entry: AudioCacheEntry = { url: URL.createObjectURL(blob), blob, bytes };
    this.map.set(clipId, entry);
    this.totalBytes += bytes;
    if (this.map.size > MAX_AUDIO_CACHE || this.totalBytes > this.maxBytes) {
      for (const [k, v] of this.map) {
        if (this.map.size <= MAX_AUDIO_CACHE && this.totalBytes <= this.maxBytes) break;
        if (k === clipId || k === pinnedId) continue;
        URL.revokeObjectURL(v.url);
        this.totalBytes = Math.max(0, this.totalBytes - v.bytes);
        this.map.delete(k);
      }
    }
    return entry;
  }

  delete(clipId: string): void {
    const cached = this.map.get(clipId);
    if (!cached) return;
    URL.revokeObjectURL(cached.url);
    this.totalBytes = Math.max(0, this.totalBytes - cached.bytes);
    this.map.delete(clipId);
  }

  clear(): void {
    for (const entry of this.map.values()) {
      URL.revokeObjectURL(entry.url);
    }
    this.map.clear();
    this.totalBytes = 0;
  }
}

export function getActiveProviderIssue(activeProvider: TtsProvider | null, providerCount: number): string | null {
  if (!activeProvider) return providerCount ? 'Select a TTS provider.' : null;
  if (!activeProvider.enabled) return `${activeProvider.name} is disabled. Enable it in Providers.`;
  if (!activeProvider.ready) return `${activeProvider.name} isn’t ready${activeProvider.status_detail ? `: ${activeProvider.status_detail}` : ''}.`;
  return null;
}

export function getBatchProviderIssues(
  lines: DialogueLine[],
  presets: CharacterVoicePreset[],
  defaultProviderId: string,
  providerById: Map<string, TtsProvider>,
): string[] {
  if (lines.length === 0) return [];
  const issues = new Set<string>();
  for (const line of lines) {
    const matched = matchPresetByCharacter(presets, line.character);
    const pid = matched?.provider_id ?? defaultProviderId;
    const pr = providerById.get(pid);
    if (!pr) {
      issues.add(`${matched ? `Preset “${matched.name}”` : 'Active voice'} uses unavailable provider “${pid}”.`);
    } else if (!pr.enabled) {
      issues.add(`${matched ? `Preset “${matched.name}”` : pr.name} uses disabled provider “${pr.name}”.`);
    } else if (!pr.ready) {
      issues.add(`${matched ? `Preset “${matched.name}”` : pr.name} provider “${pr.name}” isn’t ready.`);
    }
  }
  return [...issues];
}

export async function executeBatchSynthesis(opts: {
  workspaceId: string;
  lines: DialogueLine[];
  presets: CharacterVoicePreset[];
  providerId: string;
  voiceId: string;
  speed: number;
  format: TtsFormat;
  characterName: string;
  providerById: Map<string, TtsProvider>;
  isCurrentWorkspace: () => boolean;
  shouldStop?: () => boolean;
  onClip: (clip: TtsClip) => void;
  onProgress: (done: number, total: number) => void;
}): Promise<{
  okCount: number;
  failed: FailedBatchLine[];
  remaining: DialogueLine[];
  stopped: boolean;
  last: TtsClip | null;
}> {
  const {
    workspaceId,
    lines,
    presets,
    providerId,
    voiceId,
    speed,
    format,
    characterName,
    providerById,
    isCurrentWorkspace,
    shouldStop,
    onClip,
    onProgress,
  } = opts;
  let done = 0;
  let last: TtsClip | null = null;
  let okCount = 0;
  let stopped = false;
  const failed: FailedBatchLine[] = [];
  onProgress(0, lines.length);

  for (let i = 0; i < lines.length; i++) {
    // A workspace switch or user "Stop after current line" halts cleanly before the next line.
    if (!isCurrentWorkspace() || shouldStop?.()) {
      stopped = shouldStop?.() ?? false;
      return { okCount, failed, remaining: lines.slice(i), stopped, last };
    }
    const line = lines[i];
    const matched = matchPresetByCharacter(presets, line.character);
    const pid = matched?.provider_id ?? providerId;
    const pr = providerById.get(pid);
    if (!pr || !pr.enabled || !pr.ready) {
      failed.push({
        line,
        error: !pr
          ? `Provider “${pid}” is unavailable.`
          : !pr.enabled
            ? `Provider “${pr.name}” is disabled.`
            : `Provider “${pr.name}” isn’t ready.`,
      });
      done += 1;
      onProgress(done, lines.length);
      continue;
    }
    try {
      const clip = await mapi.synthesizeTts({
        workspace_id: workspaceId,
        provider_id: pid,
        voice_id: matched?.voice_id ?? voiceId,
        text: line.text,
        speed: matched?.speed ?? speed,
        format: matched?.format ?? format,
        title: line.suggestedTitle,
        character_name: line.character ?? (characterName.trim() || null),
      });
      if (!isCurrentWorkspace()) {
        return { okCount, failed, remaining: lines.slice(i + 1), stopped: false, last };
      }
      onClip(clip);
      last = clip;
      okCount++;
    } catch (e) {
      if (!isCurrentWorkspace()) {
        return { okCount, failed, remaining: lines.slice(i + 1), stopped: false, last };
      }
      failed.push({ line, error: loadErrorText(e) });
    }
    done += 1;
    onProgress(done, lines.length);
    if (shouldStop?.() && i + 1 < lines.length) {
      stopped = true;
      return { okCount, failed, remaining: lines.slice(i + 1), stopped, last };
    }
  }
  return { okCount, failed, remaining: [], stopped, last };
}

export function voiceReadiness(
  providers: TtsProvider[], activeProvider: TtsProvider | null, providerId: string,
  voices: TtsVoice[], voiceId: string, loadingVoices: boolean, presets: CharacterVoicePreset[],
  activePresetId: string | null, parsedLines: DialogueLine[], batchMode: boolean,
) {
  const providerById = new Map(providers.map((p) => [p.id, p]));
  const activeProviderIssue = getActiveProviderIssue(activeProvider, providers.length);
  const batchProviderIssues = batchMode ? getBatchProviderIssues(parsedLines, presets, providerId, providerById) : [];
  const missing = new Set(presets.filter(p =>
    !providerById.has(p.provider_id) || (providerId === p.provider_id && voices.length && !resolveVoiceId(voices, p.voice_id))
  ).map(p => p.id));
  const selectedPreset = presets.find(p => p.id === activePresetId);
  const voiceIssue = !loadingVoices && !voiceId && selectedPreset && missing.has(selectedPreset.id)
    ? `${selectedPreset.voice_id} isn’t available for ${selectedPreset.name}. Choose a replacement voice.` : null;
  const presetByCharacter = new Map<string | null, CharacterVoicePreset | null>();
  const resolveCharPreset = (character: string | null) => {
    if (presetByCharacter.has(character)) return presetByCharacter.get(character) ?? null;
    const matched = matchPresetByCharacter(presets, character);
    presetByCharacter.set(character, matched);
    return matched;
  };
  let missingSpeaker: CharacterVoicePreset | undefined;
  let needDefault = false;
  for (const l of parsedLines) {
    const p = resolveCharPreset(l.character);
    if (!missingSpeaker && p && missing.has(p.id)) missingSpeaker = p;
    if (!voiceId && !p) needDefault = true;
    if (missingSpeaker && (voiceId || needDefault)) break;
  }
  const batchIssue = missingSpeaker ? `Choose an available voice and save the preset for ${missingSpeaker.name}.`
    : needDefault ? 'Choose a voice for unassigned lines.' : null;
  const blockingProviderIssue = batchMode ? batchProviderIssues[0] ?? batchIssue : activeProviderIssue ?? voiceIssue;
  return { providerById, activeProviderIssue, missing, selectedPreset, missingSpeaker, voiceIssue, blockingProviderIssue };
}

// Resolve every speaker before generating the first clip, fetching once per
// provider. A custom provider with no catalog takes explicit voice IDs.
export async function resolveSpeakers(
  lines: DialogueLine[], presets: CharacterVoicePreset[], providerId: string, voices: TtsVoice[],
): Promise<CharacterVoicePreset[]> {
  const used = new Set(lines.map(l => matchPresetByCharacter(presets, l.character)?.id));
  const catalogs = new Map([[providerId, voices]]);
  const resolved = [];
  for (const preset of presets) {
    if (!used.has(preset.id)) continue;
    const pid = preset.provider_id;
    if (!catalogs.has(pid)) catalogs.set(pid, await mapi.listTtsVoices(pid));
    const list = catalogs.get(pid) ?? [];
    const id = list.length ? resolveVoiceId(list, preset.voice_id) : preset.voice_id;
    if (!id) throw new Error(`Choose an available voice and save the preset for ${preset.name}.`);
    resolved.push({ ...preset, voice_id: id });
  }
  return resolved;
}

// A page is a larger prefix of newest-first history. Preserve local writes
// since dispatch and never let a stale GET bring a deleted row back.
export function mergeClips(before: TtsClip[], live: TtsClip[], page: TtsClip[], older = false): TtsClip[] {
  const known = new Map(before.map(c => [c.id, c]));
  const current = new Map(live.map(c => [c.id, c]));
  if (older) return [...live, ...page.filter(c => !known.has(c.id) && !current.has(c.id))];
  const fresh = live.filter(c => !known.has(c.id));
  const rows: TtsClip[] = [...fresh];
  for (const clip of page) {
    const held = current.get(clip.id);
    if (known.has(clip.id)) {
      if (held) rows.push(held === known.get(clip.id) ? clip : held);
    } else if (!held) rows.push(clip);
  }
  return rows;
}

// Resume and Retry run different subsets. A stopped retry may also leave
// newly unprocessed lines alongside those paused on the previous attempt.
export function outstandingLines(
  lines: DialogueLine[], oldFailed: FailedBatchLine[], oldPaused: DialogueLine[],
  failed: FailedBatchLine[], remaining: DialogueLine[],
) {
  const attempted = new Set(lines.map(l => l.index));
  return {
    failed: [...oldFailed.filter(f => !attempted.has(f.line.index)), ...failed].sort((a,b) => a.line.index - b.line.index),
    paused: [...oldPaused.filter(l => !attempted.has(l.index)), ...remaining].sort((a,b) => a.index - b.index),
  };
}
