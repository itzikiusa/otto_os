// Generation- and version-guarded preflight state machine for Site PublishModal (OT-34.15).
// Prevents stale v1 preflight completions from clearing loading or overwriting v2 warnings,
// and ensures export only proceeds when preflight verified the exact target export version.

import type { SitePreflightResp } from './siteApi';

export interface PreflightSnapshot {
  generation: number;
  artifactId: string | null;
  targetVersionId: string | null;
  resolvedVersionId: string | null;
  loading: boolean;
  error: string | null;
  resp: SitePreflightResp | null;
}

export class SitePreflightGuard {
  private generation = 0;
  private artifactId: string | null = null;
  private targetVersionId: string | null = null;
  private resolvedVersionId: string | null = null;
  private loading = false;
  private error: string | null = null;
  private resp: SitePreflightResp | null = null;

  start(artifactId: string, versionId: string | null): number {
    this.generation += 1;
    this.artifactId = artifactId;
    this.targetVersionId = versionId;
    this.resolvedVersionId = null;
    this.error = null;
    this.resp = null;
    this.loading = Boolean(versionId);
    return this.generation;
  }

  reset(artifactId: string | null = null): void {
    this.generation += 1;
    this.artifactId = artifactId;
    this.targetVersionId = null;
    this.resolvedVersionId = null;
    this.loading = false;
    this.error = null;
    this.resp = null;
  }

  private matches(gen: number, artifactId: string, versionId: string | null): boolean {
    return (
      gen === this.generation &&
      artifactId === this.artifactId &&
      versionId === this.targetVersionId
    );
  }

  resolve(gen: number, artifactId: string, versionId: string | null, resp: SitePreflightResp): boolean {
    if (!this.matches(gen, artifactId, versionId)) return false;
    // Reject a response whose version_id disagrees with the requested export version.
    if (versionId && resp.version_id && resp.version_id !== versionId) {
      this.error = `Preflight returned version ${resp.version_id}, expected ${versionId}.`;
      this.resp = null;
      this.resolvedVersionId = null;
      this.loading = false;
      return true;
    }
    this.resp = resp;
    this.resolvedVersionId = resp.version_id ?? versionId;
    this.error = null;
    this.loading = false;
    return true;
  }

  reject(gen: number, artifactId: string, versionId: string | null, errorMessage: string): boolean {
    if (!this.matches(gen, artifactId, versionId)) return false;
    this.error = errorMessage;
    this.resp = null;
    this.resolvedVersionId = null;
    this.loading = false;
    return true;
  }

  finish(gen: number, artifactId: string, versionId: string | null): boolean {
    if (!this.matches(gen, artifactId, versionId)) return false;
    this.loading = false;
    return true;
  }

  /** Whether the current export version is verified and ready to export. */
  isBlocked(
    currentVersionId: string | null,
    readyForOffline: boolean,
    allowMissingExport: boolean,
  ): boolean {
    if (this.loading || this.error) return true;
    if (!currentVersionId) return false;
    if (!this.resp || this.resolvedVersionId !== currentVersionId) return true;
    return !readyForOffline && !allowMissingExport;
  }

  snapshot(): PreflightSnapshot {
    return {
      generation: this.generation,
      artifactId: this.artifactId,
      targetVersionId: this.targetVersionId,
      resolvedVersionId: this.resolvedVersionId,
      loading: this.loading,
      error: this.error,
      resp: this.resp,
    };
  }
}
