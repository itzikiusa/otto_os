// CodeMirror language-server plugin options shared by all pooled IDE clients.
import { EditorView } from '@codemirror/view';
import type { Extension } from '@codemirror/state';

export type MarimoMod = typeof import('@marimo-team/codemirror-languageserver');

// Marimo constructs a fresh baseTheme for every file. CodeMirror keeps every
// distinct style module on the document, even after the editor is destroyed.
// Reuse only the identical static diagnostics theme. If CodeMirror changes
// its wrapped facet shape, leave the supplied extension untouched.
let diagnosticsTheme: { rules: string; extension: Extension } | undefined;
function shareDiagnosticsTheme(extension: Extension): Extension {
  const { inner } = extension as { inner?: { facet?: unknown; value?: { getRules?: () => string } } };
  if (inner?.facet !== EditorView.styleModule) return extension;
  const rules = inner.value?.getRules?.();
  if (!rules?.includes('.cm-lsp-unnecessary')) return extension;
  diagnosticsTheme ??= { rules, extension };
  return diagnosticsTheme.rules === rules ? diagnosticsTheme.extension : extension;
}

export function marimoExtensions(
  mod: MarimoMod,
  client: InstanceType<MarimoMod['LanguageServerClient']>,
  documentUri: string,
  languageId: string,
  onLocationJump: (uri: string, line: number, column: number) => void,
): Extension[] {
  return mod.languageServerWithClient({
    client,
    documentUri,
    languageId,
    hoverEnabled: false,
    completionEnabled: false,
    signatureHelpEnabled: true,
    signatureActivateOnTyping: true,
    useSnippetOnCompletion: true,
    clientSideFiltering: true,
    renameEnabled: false,
    keyboardShortcuts: {
      goToDefinition: 'F13',
      rename: 'F13',
      codeActions: 'F13',
      signatureHelp: 'Mod-Shift-Space',
    },
    onGoToDefinition: (res) => onLocationJump(res.uri, res.range.start.line + 1, res.range.start.character + 1),
    onShowLocation: (res) => onLocationJump(res.uri, res.range.start.line + 1, res.range.start.character + 1),
  }).map(shareDiagnosticsTheme);
}
