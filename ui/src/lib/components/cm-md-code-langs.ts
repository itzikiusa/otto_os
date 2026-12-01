// Fenced code-block language registry for CodeMirror Markdown editors.
// Loaded lazily alongside `@codemirror/lang-markdown` (cm-langs.ts), and each
// nested language grammar loads on demand only when a Markdown file actually
// contains a fence for it (e.g. ```go, ```rust, ```ts, ```bash, ```yaml, ```sql…).
import { Language, LanguageDescription, LanguageSupport } from '@codemirror/language';
import type { Extension } from '@codemirror/state';
import { sql } from '@codemirror/lang-sql';
import { sqlDialect, type SqlDialectName } from '../sql-dialects.ts';
import { redisLang } from './redis-lang.ts';

/** Unwrap any CodeMirror Extension (LanguageSupport, Language/StreamLanguage, or array)
 *  into a LanguageSupport suitable for `LanguageDescription.load()`. */
export function toLanguageSupport(ext: Extension): LanguageSupport {
  if (ext instanceof LanguageSupport) return ext;
  if (ext instanceof Language) return new LanguageSupport(ext);
  if (Array.isArray(ext)) {
    let lang: Language | null = null;
    const extras: Extension[] = [];
    for (const item of ext) {
      if (!lang && item instanceof LanguageSupport) return item;
      if (!lang && item instanceof Language) lang = item;
      else extras.push(item);
    }
    if (lang) return new LanguageSupport(lang, extras);
  }
  throw new Error('Missing CodeMirror Language in extension');
}

const wrap = (loader: () => Promise<Extension>) => (): Promise<LanguageSupport> =>
  loader().then(toLanguageSupport);

const js = () => import('@codemirror/lang-javascript');
const extra = () => import('./cm-langs-extra.ts');
const config = () => import('./cm-langs-config.ts');
const infra = () => import('./cm-langs-infra.ts');

function sqlSupport(dialect: SqlDialectName): LanguageSupport {
  return sql({ dialect: sqlDialect(dialect) });
}

export const MARKDOWN_CODE_LANGUAGES: readonly LanguageDescription[] = [
  LanguageDescription.of({
    name: 'Go',
    alias: ['go', 'golang'],
    extensions: ['go'],
    load: () => import('@codemirror/lang-go').then((m) => m.go()),
  }),
  LanguageDescription.of({
    name: 'JavaScript',
    alias: ['js', 'javascript', 'mjs', 'cjs', 'node'],
    extensions: ['js', 'mjs', 'cjs'],
    load: () => js().then((m) => m.javascript()),
  }),
  LanguageDescription.of({
    name: 'JSX',
    alias: ['jsx'],
    extensions: ['jsx'],
    load: () => js().then((m) => m.javascript({ jsx: true })),
  }),
  LanguageDescription.of({
    name: 'TypeScript',
    alias: ['ts', 'typescript', 'mts', 'cts'],
    extensions: ['ts', 'mts', 'cts'],
    load: () => js().then((m) => m.javascript({ typescript: true })),
  }),
  LanguageDescription.of({
    name: 'TSX',
    alias: ['tsx'],
    extensions: ['tsx'],
    load: () => js().then((m) => m.javascript({ jsx: true, typescript: true })),
  }),
  LanguageDescription.of({
    name: 'Python',
    alias: ['py', 'python', 'python3', 'py3', 'pyi'],
    extensions: ['py', 'pyi'],
    load: () => import('@codemirror/lang-python').then((m) => m.python()),
  }),
  LanguageDescription.of({
    name: 'Rust',
    alias: ['rs', 'rust'],
    extensions: ['rs'],
    load: () => import('@codemirror/lang-rust').then((m) => m.rust()),
  }),
  LanguageDescription.of({
    name: 'Java',
    alias: ['java'],
    extensions: ['java'],
    load: () => import('@codemirror/lang-java').then((m) => m.java()),
  }),
  LanguageDescription.of({
    name: 'Kotlin',
    alias: ['kt', 'kts', 'kotlin'],
    extensions: ['kt', 'kts'],
    load: wrap(() => import('./cm-lang-kotlin.ts').then((m) => m.kotlinLang())),
  }),
  LanguageDescription.of({
    name: 'C',
    alias: ['c', 'h'],
    extensions: ['c', 'h'],
    load: wrap(() => import('./cm-lang-cpp.ts').then((m) => m.cppLang())),
  }),
  LanguageDescription.of({
    name: 'C++',
    alias: ['cpp', 'c++', 'cc', 'cxx', 'hpp', 'hxx'],
    extensions: ['cpp', 'cc', 'cxx', 'hpp'],
    load: wrap(() => import('./cm-lang-cpp.ts').then((m) => m.cppLang())),
  }),
  LanguageDescription.of({
    name: 'C#',
    alias: ['cs', 'csharp', 'c#', 'csx'],
    extensions: ['cs', 'csx'],
    load: wrap(() => import('./cm-lang-csharp.ts').then((m) => m.csharpLang())),
  }),
  LanguageDescription.of({
    name: 'F#',
    alias: ['fs', 'fsharp', 'f#', 'fsx', 'fsi'],
    extensions: ['fs', 'fsx', 'fsi'],
    load: wrap(() => import('./cm-lang-csharp.ts').then((m) => m.fsharpLang())),
  }),
  LanguageDescription.of({
    name: 'Zig',
    alias: ['zig'],
    extensions: ['zig'],
    load: wrap(() => import('./cm-lang-zig.ts').then((m) => m.zigLang())),
  }),
  LanguageDescription.of({
    name: 'JSON',
    alias: ['json', 'jsonc', 'json5', 'jsonl', 'ndjson'],
    extensions: ['json', 'jsonc', 'jsonl', 'ndjson'],
    load: () => import('@codemirror/lang-json').then((m) => m.json()),
  }),
  LanguageDescription.of({
    name: 'HTML',
    alias: ['html', 'htm', 'xhtml', 'svg', 'xml', 'svelte', 'vue'],
    extensions: ['html', 'htm', 'xml', 'svelte', 'vue'],
    load: () => import('@codemirror/lang-html').then((m) => m.html()),
  }),
  LanguageDescription.of({
    name: 'CSS',
    alias: ['css', 'scss', 'sass', 'less'],
    extensions: ['css', 'scss', 'less'],
    load: () => import('@codemirror/lang-css').then((m) => m.css()),
  }),
  LanguageDescription.of({
    name: 'SQL',
    alias: ['sql', 'ddl', 'dml', 'sqlite'],
    extensions: ['sql'],
    support: sqlSupport('standard'),
  }),
  LanguageDescription.of({
    name: 'PostgreSQL',
    alias: ['postgres', 'postgresql', 'pgsql', 'plpgsql'],
    support: sqlSupport('postgres'),
  }),
  LanguageDescription.of({
    name: 'MySQL',
    alias: ['mysql', 'mariadb'],
    support: sqlSupport('mysql'),
  }),
  LanguageDescription.of({
    name: 'ClickHouse',
    alias: ['clickhouse', 'ch'],
    support: sqlSupport('clickhouse'),
  }),
  LanguageDescription.of({
    name: 'Redis',
    alias: ['redis'],
    support: toLanguageSupport(redisLang()),
  }),
  LanguageDescription.of({
    name: 'Shell',
    alias: ['sh', 'bash', 'zsh', 'shell', 'shellscript', 'console', 'terminal', 'bats'],
    extensions: ['sh', 'bash', 'zsh'],
    load: wrap(() => extra().then((m) => m.shellLang())),
  }),
  LanguageDescription.of({
    name: 'Go Mod',
    alias: ['gomod', 'go.mod', 'gowork', 'go.work', 'mod'],
    extensions: ['mod', 'work'],
    load: wrap(() => extra().then((m) => m.goModLang())),
  }),
  LanguageDescription.of({
    name: 'YAML',
    alias: ['yaml', 'yml'],
    extensions: ['yaml', 'yml'],
    load: wrap(() => config().then((m) => m.yamlLang())),
  }),
  LanguageDescription.of({
    name: 'TOML',
    alias: ['toml'],
    extensions: ['toml'],
    load: wrap(() => config().then((m) => m.tomlLang())),
  }),
  LanguageDescription.of({
    name: 'Properties',
    alias: ['properties', 'java-properties'],
    extensions: ['properties'],
    load: wrap(() => config().then((m) => m.propertiesLang())),
  }),
  LanguageDescription.of({
    name: 'INI',
    alias: ['ini', 'conf', 'cfg', 'config'],
    extensions: ['ini', 'conf', 'cfg'],
    load: wrap(() => config().then((m) => m.confLang())),
  }),
  LanguageDescription.of({
    name: 'Dotenv',
    alias: ['env', 'dotenv'],
    extensions: ['env'],
    load: wrap(() => config().then((m) => m.dotenvLang())),
  }),
  LanguageDescription.of({
    name: 'Ignore',
    alias: ['gitignore', 'dockerignore', 'ignore'],
    load: wrap(() => config().then((m) => m.ignoreLang())),
  }),
  LanguageDescription.of({
    name: 'Requirements',
    alias: ['requirements', 'pip'],
    load: wrap(() => config().then((m) => m.requirementsLang())),
  }),
  LanguageDescription.of({
    name: 'Dockerfile',
    alias: ['dockerfile', 'docker', 'containerfile'],
    load: wrap(() => infra().then((m) => m.dockerfileLang())),
  }),
  LanguageDescription.of({
    name: 'Nginx',
    alias: ['nginx'],
    load: wrap(() => infra().then((m) => m.nginxLang())),
  }),
  LanguageDescription.of({
    name: 'Protobuf',
    alias: ['proto', 'protobuf', 'proto3'],
    extensions: ['proto'],
    load: wrap(() => infra().then((m) => m.protoLang())),
  }),
  LanguageDescription.of({
    name: 'HCL',
    alias: ['hcl', 'terraform', 'tf', 'tfvars'],
    extensions: ['hcl', 'tf', 'tfvars'],
    load: wrap(() => infra().then((m) => m.hclLang())),
  }),
  LanguageDescription.of({
    name: 'Diff',
    alias: ['diff', 'patch'],
    extensions: ['diff', 'patch'],
    load: wrap(() => infra().then((m) => m.diffLang())),
  }),
  LanguageDescription.of({
    name: 'PowerShell',
    alias: ['powershell', 'ps1', 'pwsh', 'ps'],
    extensions: ['ps1'],
    load: wrap(() => infra().then((m) => m.powershellLang())),
  }),
  LanguageDescription.of({
    name: 'Batch',
    alias: ['batch', 'bat', 'cmd', 'dos'],
    extensions: ['bat', 'cmd'],
    load: wrap(() => infra().then((m) => m.batchLang())),
  }),
  LanguageDescription.of({
    name: 'Groovy',
    alias: ['groovy', 'gradle', 'jenkinsfile'],
    extensions: ['groovy', 'gradle'],
    load: wrap(() => import('./cm-lang-groovy.ts').then((m) => m.groovyLang())),
  }),
  LanguageDescription.of({
    name: 'Makefile',
    alias: ['makefile', 'make', 'mk'],
    extensions: ['mk'],
    load: wrap(() => import('./cm-lang-makefile.ts').then((m) => m.makefileLang())),
  }),
  LanguageDescription.of({
    name: 'CMake',
    alias: ['cmake'],
    extensions: ['cmake'],
    load: wrap(() => import('./cm-lang-cpp.ts').then((m) => m.cmakeLang())),
  }),
  LanguageDescription.of({
    name: 'Meson',
    alias: ['meson'],
    load: wrap(() => import('./cm-lang-cpp.ts').then((m) => m.mesonLang())),
  }),
  LanguageDescription.of({
    name: 'WebVTT',
    alias: ['vtt', 'webvtt'],
    extensions: ['vtt'],
    load: wrap(() => infra().then((m) => m.vttLang())),
  }),
];

/** Match a fenced code-block info string like `go`, `go title="main.go"`, or `ts {1,3}`
 *  to its lazy CodeMirror LanguageDescription. */
export function resolveMarkdownCodeLanguage(info: string): LanguageDescription | null {
  const token = info.trim().split(/[\s{,]/)[0]?.replace(/^\./, '').toLowerCase() ?? '';
  if (!token) return null;
  return LanguageDescription.matchLanguageName(MARKDOWN_CODE_LANGUAGES, token, true);
}
