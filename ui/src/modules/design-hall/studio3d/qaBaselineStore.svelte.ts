// Module-scoped reactive store for 3D Studio silhouette comparison baselines (OT-34.17).
// Lives above both Studio3dQaPanel tab switches and ArtifactView's `{#key}` remounts
// so pinning v1 in QA, switching to Versions, opening v2, and returning to QA keeps the baseline.
import { SilhouetteBaselineStore, type Mesh3dSample, type SilhouetteComparisonReport } from './mediaQa';

const store = new SilhouetteBaselineStore();
let revision = $state(0);

export const qaBaselineStore = {
  get(artifactId: string): Mesh3dSample | null {
    void revision;
    return store.get(artifactId);
  },
  pin(artifactId: string, sample: Mesh3dSample): Mesh3dSample {
    const pinned = store.pin(artifactId, sample);
    revision += 1;
    return pinned;
  },
  clear(artifactId: string): void {
    store.clear(artifactId);
    revision += 1;
  },
  compare(artifactId: string, current: Mesh3dSample, gridRes = 32): SilhouetteComparisonReport | null {
    void revision;
    return store.compare(artifactId, current, gridRes);
  },
};
