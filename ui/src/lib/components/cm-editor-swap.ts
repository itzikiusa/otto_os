// Warm LSP tab-swap helpers for `CodeEditor.svelte`.
// Keeps cached lint/LSP diagnostics stable across tab switches when the pooled
// language server stayed connected and the document text did not diverge.

import { setDiagnostics } from '@codemirror/lint';
import type { EditorState, StateEffect } from '@codemirror/state';

export interface KeptDiagnosticsDecision {
  lsp: boolean;
  stale: boolean;
  hasWarmLsp: boolean;
}

/**
 * Decide whether restoring a cached `EditorState` should wipe its existing
 * diagnostics. Clearing unconditionally causes visible squiggle flicker on
 * warm tab switches because the pooled LSP client keeps open tabs alive
 * (`didClose` suppressed) and skips redundant `didOpen` when text is unchanged.
 */
export function shouldClearKeptDiagnostics(opts: KeptDiagnosticsDecision): boolean {
  if (!opts.lsp) return false;
  if (opts.stale) return true;
  return !opts.hasWarmLsp;
}

export function keptDiagnosticsResetEffects(
  keptState: EditorState,
  opts: KeptDiagnosticsDecision,
): StateEffect<unknown>[] {
  if (!shouldClearKeptDiagnostics(opts)) return [];
  const spec = setDiagnostics(keptState, []);
  if (!spec.effects) return [];
  return Array.isArray(spec.effects) ? [...spec.effects] : [spec.effects as StateEffect<unknown>];
}
