import type { TtsFormat } from '../../../lib/api/types';

interface VoiceDraft {
  providerId: string;
  voiceId: string;
  speed: number;
  format: TtsFormat;
  title: string;
  characterName: string;
  scriptText: string;
  batchMode: boolean;
  activePresetId: string | null;
}

// Never write a narration script to disk. An empty editor needs no entry.
const drafts = new Map<string, VoiceDraft>();
export function voiceDraft(scope: string) {
  return {
    initial: drafts.get(scope),
    remember(next: VoiceDraft) {
      if (next.scriptText || next.title || next.characterName) drafts.set(scope, next);
      else drafts.delete(scope);
    },
  };
}
