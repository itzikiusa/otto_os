// Pure helpers and learning-signal recorders for OttoPanel.
import { captureSignal } from '../../../lib/api/design';
import type { DesignArtifact, DesignAssistTurn, DesignProject, DesignSignal, DesignVersion } from '../../../lib/api/types';
import type { LinkRow } from '../model';
import { REJECT_REASONS, a11yFixesOf, type Finding } from './model';

export function storedAssistProvider(artifact: DesignArtifact): string | null {
  const a = artifact.meta?.assist as { provider?: unknown } | undefined;
  return typeof a?.provider === 'string' && a.provider ? a.provider : null;
}

export function parseVariantRejections(signals: DesignSignal[]): Record<string, string> {
  const next: Record<string, string> = {};
  for (const x of signals) {
    const p = x.payload ?? {};
    if (p.source !== 'variant_tray' || !x.version_id) continue;
    next[x.version_id] = REJECT_REASONS.find((r) => r.id === p.reason)?.label ?? 'Other';
  }
  return next;
}

export function resolvePanelBrandKit(
  project: DesignProject | null | undefined,
  uses: LinkRow[],
  titleForId: (id: string) => string | undefined,
): { id: string; title: string } | null {
  if (project?.brand_kit_id) {
    return { id: project.brand_kit_id, title: titleForId(project.brand_kit_id) ?? 'Brand kit' };
  }
  const t = uses.find((r) => r.link.rel === 'uses_tokens' && r.other);
  return t?.other ? { id: t.other.id, title: t.other.title } : null;
}

export function recordA11yFixSignals(artifactId: string, turn: DesignAssistTurn, requested?: Finding[]): void {
  for (const f of a11yFixesOf(turn, requested)) {
    captureSignal({
      artifact_id: artifactId,
      kind: 'a11y_fix',
      version_id: turn.version_id ?? undefined,
      session_id: turn.session_id ?? undefined,
      payload: {
        source: 'otto_panel',
        rule: f.rule,
        disposition: 'accepted',
        turn_id: turn.turn_id,
        finding: f.message.slice(0, 200),
      },
    });
  }
}

export function recordDismissFindingSignal(artifactId: string, turn: DesignAssistTurn, f: Finding): void {
  captureSignal({
    artifact_id: artifactId,
    kind: 'critique_finding',
    version_id: turn.base_version_id ?? undefined,
    payload: {
      source: 'otto_panel',
      disposition: 'dismissed',
      rule: f.rule ?? undefined,
      severity: f.severity,
      turn_id: turn.turn_id,
      finding: f.message.slice(0, 200),
    },
  });
}

export function recordKeepCurrentSignal(
  artifactId: string,
  turn: DesignAssistTurn,
  rejectedVersion: DesignVersion | null,
  headId: string | undefined,
): void {
  captureSignal({
    artifact_id: artifactId,
    kind: 'variant_rejected',
    version_id: turn.version_id ?? undefined,
    payload: {
      source: 'assist_conflict',
      turn_id: turn.turn_id,
      rejected_version_id: turn.version_id,
      rejected_seq: rejectedVersion?.seq,
      kept_version_id: headId,
    },
  });
}
