// Persistent Find-in-Path state shared between the `⌘⇧F` / `⌘⇧R` modal
// (`IdeSearchEverywhere.svelte`) and the persistent `Find` dock panel
// (`IdeFindDockPanel.svelte`). Kept in its own slice so `ideStore.svelte.ts`
// stays below the file-loc ratchet.
import type { IdeSearchItem } from '../store/ideTypes';
import { seedQueryFromSelection } from './ideFindInPathModel';

export type FindScopeMode = 'project' | 'folder' | 'custom';

class IdeFindInPathState {
  query = $state('');
  replacement = $state('');
  caseSensitive = $state(false);
  wholeWord = $state(false);
  regex = $state(false);
  fileGlob = $state('');
  scopeMode = $state<FindScopeMode>('project');
  customScopePath = $state('');
  results = $state.raw<IdeSearchItem[]>([]);
  truncated = $state(false);
  activeIndex = $state(0);

  /** Seed query from the focused editor's single-line selection (when non-empty),
   *  otherwise preserve the previous Find-in-Path query & flags. */
  seedFromSelection(selText: string | null | undefined): boolean {
    const seeded = seedQueryFromSelection(selText);
    if (seeded === null) return false;
    this.query = seeded;
    return true;
  }

  applyScopeOverride(scopePath: string | null | undefined): void {
    if (scopePath) {
      this.customScopePath = scopePath;
      this.scopeMode = 'custom';
    }
  }

  recordResults(items: readonly IdeSearchItem[], truncated: boolean): void {
    this.results = [...items];
    this.truncated = truncated;
    if (this.activeIndex >= this.results.length) this.activeIndex = 0;
  }

  reset(): void {
    this.query = '';
    this.replacement = '';
    this.caseSensitive = false;
    this.wholeWord = false;
    this.regex = false;
    this.fileGlob = '';
    this.scopeMode = 'project';
    this.customScopePath = '';
    this.results = [];
    this.truncated = false;
    this.activeIndex = 0;
  }
}

export const ideFindInPath = new IdeFindInPathState();
