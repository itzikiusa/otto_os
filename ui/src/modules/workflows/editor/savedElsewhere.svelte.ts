// The open workflow, saved from another window, by an agent or over the API. An
// unedited editor shows the new version where it stands; unsaved edits stay on
// their old base version (so a save still asks) and `offered` drives a notice
// with the comparison. Nothing changes under a save in progress or an open
// dialog: the workflow is read again afterwards.
import { untrack } from 'svelte';
import { api } from '../../../lib/api/client';
import type { Workflow } from '../../../lib/api/types';
import { useResourceSync } from '../../../lib/resourceSync.svelte';

export interface EditorHost {
  /** The workflow on screen, null while it loads. */
  current(): Workflow | null;
  /** A save in progress or an open dialog. */
  busy(): boolean;
  unsaved(): boolean;
  /** Replace what is on screen. */
  show(w: Workflow): void;
  /** The same version under another name or description. */
  rename(w: Workflow): void;
  /** A version was added. */
  added(): void;
}

export class SavedElsewhere {
  private newer = $state.raw<Workflow | null>(null);
  private recheck = $state(false);
  private seq = 0;
  private host: EditorHost;

  constructor(host: EditorHost) {
    this.host = host;
  }

  /** The newer save an editor with unsaved edits has not taken yet. */
  get offered(): Workflow | null {
    const wf = this.host.current();
    return this.newer && wf && this.newer.id === wf.id && (this.newer.version ?? 0) > (wf.version ?? 0) ? this.newer : null;
  }

  async follow(): Promise<void> {
    const id = this.host.current()?.id;
    if (!id) return;
    if (this.host.busy()) { this.recheck = true; return; }
    const mine = ++this.seq;
    let w: Workflow;
    try {
      w = await api.bg.get<Workflow>(`/workflows/${encodeURIComponent(id)}`);
    } catch {
      return; // the next cue or a reconnect reads again
    }
    const wf = this.host.current();
    if (mine !== this.seq || wf?.id !== id) return;
    if (this.host.busy()) { this.recheck = true; return; }
    const have = wf.version ?? 0, got = w.version ?? 0;
    if (got < have || (got === have && w.updated_at === wf.updated_at)) return;
    if (got === have) { this.host.rename(w); return; }
    if (this.host.unsaved()) this.newer = w;
    else { this.host.show(w); this.newer = null; }
    this.host.added();
  }

  /** Call during the editor's init. */
  start(): void {
    $effect(() => {
      if (!this.recheck || this.host.busy()) return;
      untrack(() => { this.recheck = false; void this.follow(); });
    });
    useResourceSync({ kinds: ['workflow'], workspaceId: () => this.host.current()?.workspace_id, refetch: () => this.follow() });
  }
}
