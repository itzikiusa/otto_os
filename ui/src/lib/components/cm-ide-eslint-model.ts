// ESLint in the IDE editor (pure helpers; the client is cm-ide-eslint.ts). The daemon runs
// `vscode-eslint-language-server` (from vscode-langservers-extracted) once per package that
// lists eslint, with the project's own node_modules/eslint, and only for a trusted project
// (crates/otto-ide/src/lsp_host/eslint.rs). No store, no CodeMirror: node unit tests run it.
import type { IdeDiagnostic } from '../api/types';

/** The pool language id of the ESLint server. */
export const ESLINT_LANG = 'eslint';

const LINTABLE: Record<string, string> = {
  js: 'javascript', mjs: 'javascript', cjs: 'javascript', jsx: 'javascriptreact',
  ts: 'typescript', mts: 'typescript', cts: 'typescript', tsx: 'typescriptreact',
};

function extOf(path: string): string {
  const base = path.slice(path.lastIndexOf('/') + 1);
  const dot = base.lastIndexOf('.');
  return dot > 0 ? base.slice(dot + 1).toLowerCase() : '';
}

/** The LSP language id ESLint lints `path` as, or null for a file it doesn't. */
export function eslintLanguageId(path: string): string | null {
  return LINTABLE[extOf(path)] ?? null;
}

/** Whether a package.json's text lists eslint (dependencies or devDependencies). */
export function packageListsEslint(text: string | null): boolean {
  if (!text) return false;
  try {
    const pkg = JSON.parse(text) as { dependencies?: Record<string, unknown>; devDependencies?: Record<string, unknown> };
    return Boolean(pkg?.dependencies?.eslint ?? pkg?.devDependencies?.eslint);
  } catch {
    return false;
  }
}

/** The package an ESLint server lints `file` under: the nearest directory at or above it,
 *  never above `projectRoot`, whose package.json lists eslint (the daemon checks the same
 *  and that node_modules/eslint is installed). `readPackageJson(dir)` is null when absent. */
export async function eslintPackageDirFor(
  file: string,
  projectRoot: string,
  readPackageJson: (dir: string) => Promise<string | null>,
): Promise<string | null> {
  const root = projectRoot.replace(/\/+$/, '') || '/';
  if (!file.startsWith(`${root === '/' ? '' : root}/`)) return null;
  let dir = file.slice(0, file.lastIndexOf('/'));
  for (;;) {
    if (packageListsEslint(await readPackageJson(dir))) return dir;
    if (dir === root || dir.length <= root.length) return null;
    dir = dir.slice(0, dir.lastIndexOf('/')) || '/';
  }
}

export interface RawEslintDiagnostic {
  range: { start: { line: number; character: number }; end: { line: number; character: number } };
  severity?: number;
  message: string;
  source?: string;
  code?: string | number | null;
}

/** Problems entries for one file's ESLint report (source `eslint`, the store keeps them apart). */
export function eslintProblems(path: string, items: readonly RawEslintDiagnostic[]): IdeDiagnostic[] {
  return items.map((d) => ({
    path,
    line: d.range.start.line + 1,
    column: d.range.start.character + 1,
    end_line: d.range.end.line + 1,
    end_column: d.range.end.character + 1,
    severity: d.severity === 1 ? 'error' : d.severity === 2 ? 'warning' : d.severity === 4 ? 'hint' : 'info',
    message: d.message,
    source: ESLINT_LANG,
    code: d.code != null ? String(d.code) : null,
  }));
}
