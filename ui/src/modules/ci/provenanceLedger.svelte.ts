// In-session cross-provider artifact provenance ledger (OT-25.03).
// Records observed artifacts from GitHub Actions and Jenkins so that opening a
// promoted artifact in a second pipeline traces back to its origin by digest
// and flags any same-name digest substitution automatically.

import {
  canonicalArtifactName,
  traceArtifactProvenance,
  type ArtifactProvenance,
  type ArtifactProvenanceChain,
} from './ciAnalysisModel';

const MAX_RECORDS = 200;

class ProvenanceLedger {
  #records = $state.raw<ArtifactProvenance[]>([]);

  private keyOf(p: ArtifactProvenance): string {
    return `${p.provider}|${p.pipeline_id}|${p.repo_or_job}|${p.run_id}|${p.run_attempt ?? ''}|${p.artifact_id ?? ''}|${canonicalArtifactName(p.artifact_name)}|${p.digest ?? ''}`;
  }

  /** Record one or more observed provenance entries (idempotent, bounded). */
  record(items: readonly ArtifactProvenance[]): void {
    if (items.length === 0) return;
    const byKey = new Map<string, ArtifactProvenance>();
    for (const existing of this.#records) byKey.set(this.keyOf(existing), existing);
    let changed = false;
    for (const item of items) {
      const k = this.keyOf(item);
      const prev = byKey.get(k);
      if (!prev || prev.digest !== item.digest || prev.test_results?.total !== item.test_results?.total) {
        byKey.set(k, item);
        changed = true;
      }
    }
    if (!changed) return;
    const next = [...byKey.values()];
    this.#records = next.length > MAX_RECORDS ? next.slice(next.length - MAX_RECORDS) : next;
  }

  /** Trace one target artifact against all recorded artifacts across providers. */
  trace(target: ArtifactProvenance): ArtifactProvenanceChain {
    return traceArtifactProvenance(target, this.#records);
  }

  get all(): readonly ArtifactProvenance[] {
    return this.#records;
  }

  clear(): void {
    this.#records = [];
  }
}

export const provenanceLedger = new ProvenanceLedger();
