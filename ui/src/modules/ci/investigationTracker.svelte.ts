// In-session tracker of active vs resolved CI investigations (OT-25.20).
// Feeds real unresolved investigation state into artifact expiry reminders
// (`CiRunInsightsCard.svelte`), removing reminders immediately once an
// investigation is resolved.

import type { CiEvidencePacket, CiProvider } from './investigationModel';

export interface TrackedCiInvestigation {
  readonly investigationId: string;
  readonly provider: CiProvider;
  readonly repoOrJob: string;
  readonly runId: string;
  readonly attempt: number;
  readonly revision: string;
  readonly resolved: boolean;
  readonly openedAtMs: number;
  readonly resolvedAtMs?: number;
}

class CiInvestigationTracker {
  #items = $state.raw<TrackedCiInvestigation[]>([]);

  register(packet: Readonly<CiEvidencePacket>): void {
    const id = packet.packetDigest;
    const existing = this.#items.find((x) => x.investigationId === id);
    if (existing) return;
    const entry: TrackedCiInvestigation = {
      investigationId: id,
      provider: packet.provider,
      repoOrJob: packet.repoOrJob,
      runId: packet.runId,
      attempt: packet.runAttempt ?? (packet.provider === 'jenkins' ? packet.runNumber : 1),
      revision: packet.revision ?? '',
      resolved: false,
      openedAtMs: Date.now(),
    };
    this.#items = [...this.#items, entry];
  }

  markResolved(investigationId: string, resolved = true): void {
    let changed = false;
    const next = this.#items.map((item) => {
      if (item.investigationId !== investigationId || item.resolved === resolved) return item;
      changed = true;
      return { ...item, resolved, resolvedAtMs: resolved ? Date.now() : undefined };
    });
    if (changed) this.#items = next;
  }

  forRun(
    provider: CiProvider,
    repoOrJob: string,
    runId: string,
    opts?: { readonly attempt?: number; readonly revision?: string },
  ): readonly TrackedCiInvestigation[] {
    return this.#items.filter((item) => {
      if (item.provider !== provider || item.repoOrJob !== repoOrJob || item.runId !== runId) {
        return false;
      }
      if (opts?.attempt !== undefined && item.attempt !== opts.attempt) {
        return false;
      }
      if (opts?.revision && item.revision && item.revision !== opts.revision) {
        return false;
      }
      return true;
    });
  }

  get all(): readonly TrackedCiInvestigation[] {
    return this.#items;
  }

  clear(): void {
    this.#items = [];
  }
}

export const ciInvestigationTracker = new CiInvestigationTracker();
