import { getCollator } from '../../../lib/intlCache.ts';
import type { IdeScannedRepo } from '../../../lib/api/types/ide-intelligence';
import type { IdeFsEntry } from '../store/ideTypes';

export type RepoTech = 'go' | 'java' | 'kotlin' | 'rust' | 'zig' | 'cpp' | 'dotnet' | 'unity' | 'angular' | 'nextjs' | 'svelte' | 'nuxt' | 'vue' | 'react' | 'vite' | 'node' | 'python';

const REPO_COLLATOR = getCollator();

function pathLeaf(p: string): string {
  const clean = p.replace(/\/+$/, '');
  const idx = clean.lastIndexOf('/');
  return idx >= 0 ? clean.slice(idx + 1) : clean;
}

/**
 * Normalize and deduplicate scanned child repositories by canonical `path` so
 * symlink aliases under `~` (e.g. `support_agent -> supprt_agent`) never
 * collide on Svelte's keyed `{#each ... (entry.path)}` block.
 */
export function buildDedupedBulkRepos(repos: readonly IdeScannedRepo[]): {
  entries: IdeFsEntry[];
  techByPath: Record<string, RepoTech[]>;
} {
  const byPath = new Map<string, IdeScannedRepo>();
  for (let i = 0; i < repos.length; i++) {
    const r = repos[i];
    const cleanPath = (r.path || '').trim().replace(/\/+$/, '');
    if (!cleanPath) continue;
    const prev = byPath.get(cleanPath);
    if (!prev) {
      byPath.set(cleanPath, { ...r, path: cleanPath });
      continue;
    }
    // Prefer the entry whose directory name matches the canonical path's leaf
    // (the real folder rather than a sibling symlink alias).
    const leaf = pathLeaf(cleanPath);
    if (r.name === leaf && prev.name !== leaf) {
      byPath.set(cleanPath, { ...r, path: cleanPath });
    }
  }

  const deduped = [...byPath.values()].sort((a, b) => REPO_COLLATOR.compare(a.name, b.name));
  const techByPath: Record<string, RepoTech[]> = {};
  const entries: IdeFsEntry[] = deduped.map((r) => {
    const detected = repoLanguages(r);
    if (detected.length > 0) techByPath[r.path] = detected;
    return { name: r.name, path: r.path, kind: 'dir' as const };
  });
  return { entries, techByPath };
}

export function dedupeFsDirEntries(entries: readonly IdeFsEntry[], includeHidden = false): IdeFsEntry[] {
  const byPath = new Map<string, IdeFsEntry>();
  for (let i = 0; i < entries.length; i++) {
    const e = entries[i];
    if (e.kind !== 'dir' || (!includeHidden && e.name.startsWith('.'))) continue;
    const cleanPath = (e.path || '').trim().replace(/\/+$/, '');
    if (!cleanPath) continue;
    const prev = byPath.get(cleanPath);
    if (!prev || (e.name === pathLeaf(cleanPath) && prev.name !== pathLeaf(cleanPath))) {
      byPath.set(cleanPath, { ...e, path: cleanPath });
    }
  }
  return [...byPath.values()].sort((a, b) => REPO_COLLATOR.compare(a.name, b.name));
}

export const repoLanguageLabels: Record<RepoTech, string> = {
  go: 'Go', java: 'Java', kotlin: 'Kotlin', rust: 'Rust', zig: 'Zig', cpp: 'C / C++',
  dotnet: '.NET', unity: 'Unity', angular: 'Angular', nextjs: 'Next.js', svelte: 'Svelte',
  nuxt: 'Nuxt', vue: 'Vue', react: 'React', vite: 'Vite', node: 'TS / Node', python: 'Python',
};

/** Use all recognized ecosystems from a current daemon. Retain the kind and
 * flag mapping for older responses, including mixed Unreal and .NET projects. */
export function repoLanguages(r: IdeScannedRepo): RepoTech[] {
  if (r.languages?.length) {
    const names = r.languages.map(x => x === 'unreal' ? 'cpp' : x)
      .filter((x): x is RepoTech => Object.prototype.hasOwnProperty.call(repoLanguageLabels, x));
    if (names.length) return [...new Set(names)];
  }
  const detected: RepoTech[] = [];
  const k = (r.kind || '').toLowerCase();
  if (r.has_go_mod || k === 'go') detected.push('go');
  if (r.has_pom_or_gradle || k === 'java' || k === 'maven' || k === 'gradle') detected.push('java');
  if (k === 'kotlin') detected.push('kotlin');
  if (k === 'rust') detected.push('rust');
  if (k === 'zig') detected.push('zig');
  if (k === 'cpp' || k === 'c' || k === 'unreal') detected.push('cpp');
  if (k === 'unity') detected.push('unity');
  if (r.has_dotnet || k === 'dotnet' || k === 'csharp' || k === 'fsharp') detected.push('dotnet');
  if (k === 'angular' || k === 'nextjs' || k === 'svelte' || k === 'nuxt' || k === 'vue' || k === 'react' || k === 'vite') detected.push(k);
  if (k === 'node' || k === 'ts' || k === 'javascript' || k === 'typescript') detected.push('node');
  if (k === 'python') detected.push('python');
  return detected;
}

/** Fallback for older daemons and the directory listing of a remote target. */
export function listingLanguages(entries: readonly IdeFsEntry[]): RepoTech[] {
  const names = new Set(entries.filter(e => e.kind !== 'dir').map(e => e.name));
  const dirs = new Set(entries.filter(e => e.kind === 'dir').map(e => e.name));
  const detected: RepoTech[] = [];
  if (names.has('go.mod') || names.has('go.work')) detected.push('go');
  if (names.has('pom.xml') || names.has('build.gradle') || names.has('build.gradle.kts')) detected.push('java');
  if (names.has('Cargo.toml')) detected.push('rust');
  if (names.has('build.zig') || names.has('build.zig.zon')) detected.push('zig');
  if (names.has('CMakeLists.txt') || names.has('CMakePresets.json') || names.has('meson.build') || names.has('compile_commands.json') || [...names].some(n => /\.(?:uproject|uplugin)$/i.test(n))) detected.push('cpp');
  if (dirs.has('Assets') && dirs.has('ProjectSettings')) detected.push('unity');
  else if (names.has('global.json') || names.has('Directory.Build.props') || [...names].some(n => /\.(?:sln|slnx|csproj|fsproj)$/i.test(n))) detected.push('dotnet');
  const config = (prefix: string) => ['js', 'ts', 'cjs', 'mjs', 'mts'].some(ext => names.has(prefix + '.config.' + ext));
  if (names.has('angular.json') || names.has('.angular-cli.json')) detected.push('angular');
  else if (config('next')) detected.push('nextjs');
  else if (config('svelte')) detected.push('svelte');
  else if (config('nuxt')) detected.push('nuxt');
  else if (config('vue')) detected.push('vue');
  else if (config('vite')) detected.push('vite');
  else if (names.has('package.json')) detected.push('node');
  if (names.has('pyproject.toml') || names.has('requirements.txt') || names.has('setup.py') || names.has('Pipfile')) detected.push('python');
  return detected;
}
