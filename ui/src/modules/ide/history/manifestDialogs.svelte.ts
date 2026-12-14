import type { IdeTargetSpec } from '../../../lib/api/types';
import { auth } from '../../../lib/stores/auth.svelte';

/** Keep results while the explorer remounts at a responsive breakpoint. */
export class ManifestDialogs {
  output = $state.raw<{ title: string; output: string } | null>(null);
  tidy = $state.raw<{ path: string; target: IdeTargetSpec } | null>(null);

  close() { this.tidy = null; this.output = null; }

  showOutput = (title: string, output: string) => { this.output = { title, output }; };

  get previewTidy() {
    if (!auth.isRoot || auth.isImpersonating) return undefined;
    return (path: string, target: IdeTargetSpec) => { this.tidy = { path, target }; };
  }
}
