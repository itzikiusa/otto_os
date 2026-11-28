// Before the active file is saved: "Fix ESLint problems on save" (off by default) applies
// ESLint's fix-all edits (cm-ide-eslint.ts), then "Format on save" formats. ideStore.saveFile.
import { idePreferences } from '../../../lib/idePreferences.svelte';
import type { IdeTextEdit } from '../../../lib/api/types';

export interface IdeSavePrepHost {
  readonly activePath: string | null;
  readonly formatOnSave: boolean;
  applyQuickFixEdits(edits: IdeTextEdit[], title?: string): Promise<boolean>;
  formatActiveFile(): Promise<void>;
}

export async function prepareActiveSave(host: IdeSavePrepHost): Promise<void> {
  if (idePreferences.current.eslintFixOnSave && host.activePath) {
    const { eslintFixAllEdits } = await import('../../../lib/components/cm-ide-eslint');
    const edits = await eslintFixAllEdits(host.activePath);
    if (edits?.length) await host.applyQuickFixEdits(edits, 'Fixed ESLint problems');
  }
  if (host.formatOnSave) await host.formatActiveFile();
}
