import { untrack } from 'svelte';
import * as api from '../../../lib/api/design';
import type { DesignArtifact, DesignVersion } from '../../../lib/api/types';
import {
  createMirrorEditRecoveryState,
  onMirrorAutosaveCompleted,
  resolveMirrorRevertAction,
  type MirrorEditRecoveryState,
} from './reviewTools';

export function mirrorSource(
  getArtifact: () => DesignArtifact | null,
  getVersions: () => readonly DesignVersion[],
  getBase: () => string | null,
): {
  text: () => string | null;
  revertAction: () => { restoreText: string | null; label: string; needsPersist: boolean };
  resetRecovery: (text: string | null) => void;
} {
  /** Upstream source text (from the latest `import` / `sync` version) for live mirror divergence checks (OT-34.08). */
  let upstreamSourceText = $state<string | null>(null);
  let upstreamLoadedFor = '';
  let recovery = $state<MirrorEditRecoveryState>(createMirrorEditRecoveryState(null));
  let recoveryFor = '';

  // OT-34.08: load the latest upstream source version content whenever a mirrored
  // or adopted text artifact is open so MirrorBanner compares working edits against
  // the real upstream source (including when a newer upstream sync version arrives).
  $effect(() => {
    const a = getArtifact();
    const latestUpstream = getVersions().find((v) => v.kind === 'import' || v.kind === 'sync') ?? null;
    if (!a?.source_kind) {
      upstreamSourceText = null;
      upstreamLoadedFor = '';
      return;
    }
    const key = `${a.id}:${latestUpstream?.id ?? 'base'}`;
    if (key === upstreamLoadedFor) return;
    if (!latestUpstream) {
      upstreamSourceText = getBase();
      return;
    }
    upstreamLoadedFor = key;
    let alive = true;
    void api.fetchContent(a.id, { asText: true, version: latestUpstream.id }).then(
      (res) => {
        if (alive) upstreamSourceText = res.text;
      },
      () => {
        if (alive) upstreamSourceText = getBase();
      },
    );
    return () => {
      alive = false;
    };
  });

  // Keep pre-edit snapshot alive across autosave cycles until resolved.
  $effect(() => {
    const aid = getArtifact()?.id ?? '';
    const base = getBase();
    const up = upstreamSourceText ?? base;
    untrack(() => {
      if (aid !== recoveryFor) {
        recoveryFor = aid;
        recovery = createMirrorEditRecoveryState(up ?? base);
        return;
      }
      recovery = onMirrorAutosaveCompleted(recovery, base, up);
    });
  });

  return {
    text: () => upstreamSourceText ?? getBase(),
    revertAction: () => resolveMirrorRevertAction(recovery, upstreamSourceText ?? getBase(), getBase()),
    resetRecovery: (text: string | null) => {
      recovery = createMirrorEditRecoveryState(text);
    },
  };
}
