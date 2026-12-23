// The way to the presets (saved logins, header groups and scripts) that is
// always there: it loads the list (./savedParts.svelte.ts) with the first
// request that uses one, or when the page shows them, and holds their dialog.

import type { ApiRequest, ApiSavedKind, ApiSavedPart, Id } from '../../api/types';
import type { ScriptStep, WholeRequest } from '../../api/savedParts';
import type { ApiDraft } from './model';

type Lib = typeof import('./savedParts.svelte');

/** The open dialog: the page of a kind, or the form of one item. */
export interface SavedDialog { kind: ApiSavedKind; edit?: ApiSavedPart }
/** The question before a script that is new to this computer (./scriptRuns.svelte.ts). */
export interface ScriptQuestion { step: ScriptStep; answer: (yes: boolean) => void }

class SavedAccess {
  private lib = $state.raw<Lib | null>(null);
  private timer: ReturnType<typeof setTimeout> | null = null;
  dialog = $state.raw<SavedDialog | null>(null);
  /** The collection or folder a preset is chosen for. */
  target = $state.raw<{ id: Id; name: string; requests: number } | null>(null);
  question = $state.raw<ScriptQuestion | null>(null);
  /** The mounted place that shows the dialogs. */
  host = $state.raw<object | null>(null);

  async load(): Promise<Lib> {
    return (this.lib ??= await import('./savedParts.svelte'));
  }

  /** `d` with what it points at, read now: a send always takes the current
   *  version. Null when it points at nothing. Throws one plain sentence when an
   *  item is gone. */
  async whole(d: ApiDraft): Promise<WholeRequest | null> {
    return d.saved ? (await this.load()).savedParts.whole(d) : null;
  }

  /** `d` with what it points at, as far as that is loaded; for showing. */
  view(d: ApiDraft): ApiDraft {
    return d.saved && this.lib ? this.lib.savedParts.view(d) : d;
  }

  /** Requests as they are exported: with the headers and scripts of their links
   *  written in, and the login without its secret. */
  async written(requests: ApiRequest[]): Promise<ApiRequest[]> {
    if (!requests.some((r) => r.extras?.saved)) return requests;
    return (await this.load()).savedParts.written(requests);
  }

  /** Read the list for `view`, once. */
  async warm(): Promise<void> {
    const { savedParts } = await this.load();
    if (!savedParts.loaded && !savedParts.loading) await savedParts.refresh();
  }

  /** Something was saved or deleted elsewhere: read again if anyone looked. */
  changed(): void {
    if (this.lib?.savedParts.loaded) this.timer ??= setTimeout(() => { this.timer = null; void this.lib?.savedParts.refresh(); }, 300);
  }

  open(kind: ApiSavedKind = 'auth', edit?: ApiSavedPart): void {
    this.dialog = { kind, edit };
  }
  close(): void {
    this.question?.answer(false);
    this.dialog = this.target = this.question = null;
  }
}

export const savedAccess = new SavedAccess();
