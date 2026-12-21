// Vault Pass 5 — Repository package coverage, parser vs no-symbols
// classification, scan exclusion explainer, decision superseding,
// incident-to-runbook step linking, and printable offline procedure bundles
// (OT-31.18, OT-31.19, OT-31.20, OT-31.23, OT-31.24, OT-31.25).

import { escapeHtml } from '../../lib/html.ts';
import { okfMetadata } from './okfMetadata.ts';
import {
  extractLinksFromMarkdown,
  normalizeVaultPath,
  resolveVaultLink,
  stripMdExt,
  type VaultNoteSnapshot,
} from './p5LinksGraph.ts';
import { classifyVerificationStatus, type VerificationStatus } from './p5Search.ts';
import {
  validateRelativeAssetLinks,
  type ExportAssetValidationReport,
} from './p5DocIntel.ts';

export interface RepoPackageSpec {
  packageName: string;
  packagePath: string;
  ecosystem: string;
  sourceFiles: string[];
}

export interface PackageCoverageItem {
  packageName: string;
  packagePath: string;
  ecosystem: string;
  totalFiles: number;
  documentedFiles: number;
  coveragePct: number;
  linkedNotes: string[];
  verifiedNotes: number;
  undocumentedFiles: string[];
}

export interface PackageCoverageReport {
  packages: PackageCoverageItem[];
  overallCoveragePct: number;
}

export type FileSymbolScanOutcome =
  | 'parsed_with_symbols'
  | 'parsed_no_symbols'
  | 'unsupported_parser';

export interface FileSymbolClassification {
  path: string;
  outcome: FileSymbolScanOutcome;
  language: string | null;
  symbols: string[];
  reason: string;
}

export interface ScanExclusionExplanation {
  path: string;
  excluded: boolean;
  metadataOnly: boolean;
  ruleCode: string;
  explanation: string;
  remediation: string;
}

export interface SupersedeDecisionResult {
  archivedUpdated: string;
  replacementUpdated: string;
  supersededByLink: string;
}

export interface RunbookStepIncident {
  incidentPath: string;
  incidentId: string;
  runbookPath: string;
  stepHeading: string;
  summary: string;
  stepExists: boolean;
  missingTarget: string | null;
}

export interface OfflineProcedureBundle {
  title: string;
  generatedAt: string;
  documents: Array<{ path: string; title: string; anchorId: string; verification: VerificationStatus }>;
  missingTargets: string[];
  assetValidation: ExportAssetValidationReport;
  markdown: string;
  printableHtml: string;
}

function sourceCoversFile(resource: string, relFile: string, pkgPath: string): boolean {
  const clean = resource.trim().replace(/\\/g, '/').replace(/^(?:\.\/|\/)+/, '').split('#')[0] ?? '';
  if (!clean) return false;
  if (clean === relFile || relFile.endsWith(`/${clean}`)) return true;
  const dir = clean.replace(/\/+$/, '');
  return Boolean(dir && (relFile.startsWith(`${dir}/`) || (pkgPath && dir === pkgPath)));
}

/** OT-31.18 — Compute documentation coverage by repository package. */
export function computePackageCoverage(
  packages: readonly RepoPackageSpec[],
  notes: readonly VaultNoteSnapshot[],
  nowMs = Date.now(),
): PackageCoverageReport {
  const parsedNotes = notes.map((n) => {
    const fm = n.frontmatter ?? {};
    const meta = okfMetadata(fm, nowMs);
    const resources = meta.sources.map((s) => s.resource);
    for (const k of ['package', 'service'] as const) {
      if (typeof fm[k] === 'string' && fm[k].trim()) resources.push(fm[k].trim());
    }
    const ver = classifyVerificationStatus(fm, nowMs);
    return {
      path: n.path,
      resources,
      verified: ver === 'human_verified' || ver === 'machine_verified',
    };
  });

  // Assign each source file exclusively to its deepest owning package (OT-31.18).
  const normDir = (p: string) => p.trim().replace(/\\/g, '/').replace(/^(?:\.\/|\/)+|\/+$/g, '').replace(/^\.$/, '');
  const pkgNorms = packages.map((pkg) => ({ pkg, dir: normDir(pkg.packagePath) }));
  const ownsFile = (pkgDir: string, file: string): boolean => {
    const f = normDir(file);
    if (pkgDir && !(f === pkgDir || f.startsWith(`${pkgDir}/`))) return false;
    // Reject if a deeper nested package also contains `f`.
    return !pkgNorms.some(
      (other) => other.dir.length > pkgDir.length && (f === other.dir || f.startsWith(`${other.dir}/`)),
    );
  };

  const uniqueAll = new Set<string>();
  const uniqueDoc = new Set<string>();
  const items: PackageCoverageItem[] = pkgNorms.map(({ pkg, dir }) => {
    const ownedFiles = pkg.sourceFiles.filter((f) => ownsFile(dir, f));
    const linkedNotes = new Set<string>();
    const documented = new Set<string>();
    let verifiedNotes = 0;

    for (const note of parsedNotes) {
      let matched = false;
      for (const res of note.resources) {
        if (res.toLowerCase() === pkg.packageName.toLowerCase() || (dir && res.replace(/\/+$/, '') === dir)) {
          matched = true;
          ownedFiles.forEach((f) => documented.add(f));
        } else {
          for (const f of ownedFiles) {
            if (sourceCoversFile(res, f, dir)) {
              matched = true;
              documented.add(f);
            }
          }
        }
      }
      if (matched && !linkedNotes.has(note.path)) {
        linkedNotes.add(note.path);
        if (note.verified) verifiedNotes++;
      }
    }

    const totalFiles = ownedFiles.length;
    const documentedFiles = documented.size;
    ownedFiles.forEach((f) => uniqueAll.add(f));
    documented.forEach((f) => uniqueDoc.add(f));
    const coveragePct = totalFiles === 0 ? (linkedNotes.size ? 100 : 0) : Math.round((documentedFiles / totalFiles) * 1000) / 10;
    return {
      packageName: pkg.packageName,
      packagePath: pkg.packagePath,
      ecosystem: pkg.ecosystem,
      totalFiles,
      documentedFiles,
      coveragePct,
      linkedNotes: Array.from(linkedNotes).sort(),
      verifiedNotes,
      undocumentedFiles: ownedFiles.filter((f) => !documented.has(f)),
    };
  });

  return {
    packages: items,
    overallCoveragePct: uniqueAll.size === 0 ? 0 : Math.round((uniqueDoc.size / uniqueAll.size) * 1000) / 10,
  };
}

const SUPPORTED_EXT_LANG: Record<string, string> = {
  rs: 'rust',
  ts: 'typescript',
  tsx: 'typescript',
  js: 'javascript',
  jsx: 'javascript',
  mjs: 'javascript',
  py: 'python',
  go: 'go',
  java: 'java',
  svelte: 'svelte',
  sql: 'sql',
};

/** OT-31.19 — Distinguish unsupported parsers from supported files without symbols. */
export function classifySourceFileSymbols(path: string, content: string): FileSymbolClassification {
  const dot = path.lastIndexOf('.');
  const ext = dot >= 0 ? path.slice(dot + 1).toLowerCase() : '';
  const lang = SUPPORTED_EXT_LANG[ext] ?? null;
  if (!lang) {
    return {
      path,
      outcome: 'unsupported_parser',
      language: null,
      symbols: [],
      reason: ext
        ? `No symbol parser registered for .${ext} files (unsupported parser)`
        : 'No symbol parser registered for extensionless file',
    };
  }
  const patterns: Record<string, RegExp> = {
    rust: /\b(?:fn|struct|enum|trait|type|const)\s+([A-Za-z_][A-Za-z0-9_]*)/,
    typescript: /\b(?:function|class|interface|type|enum)\s+([A-Za-z_][A-Za-z0-9_]*)|^export\s+(?:const|let)\s+([A-Za-z_][A-Za-z0-9_]*)/,
    javascript: /\b(?:function|class)\s+([A-Za-z_][A-Za-z0-9_]*)|^export\s+(?:const|let)\s+([A-Za-z_][A-Za-z0-9_]*)/,
    svelte: /\b(?:function|class|interface|type)\s+([A-Za-z_][A-Za-z0-9_]*)|^export\s+(?:const|let)\s+([A-Za-z_][A-Za-z0-9_]*)/,
    python: /^(?:async\s+)?(?:def|class)\s+([A-Za-z_][A-Za-z0-9_]*)/,
    go: /^func\s+(?:\([^)]*\)\s*)?([A-Za-z_][A-Za-z0-9_]*)|^type\s+([A-Za-z_][A-Za-z0-9_]*)/,
    java: /\b(?:class|interface|enum|record)\s+([A-Za-z_][A-Za-z0-9_]*)/,
    sql: /^create\s+(?:or\s+replace\s+)?(?:table|view|function|procedure)\s+(?:if\s+not\s+exists\s+)?([A-Za-z_][A-Za-z0-9_.]*)/i,
  };
  const re = patterns[lang];
  const symbols: string[] = [];
  for (const rawLine of content.split(/\r?\n/)) {
    let line = rawLine.trim();
    if (!line || line.startsWith('//') || line.startsWith('/*') || line.startsWith('*') || line.startsWith('--') || (lang === 'python' && line.startsWith('#'))) {
      continue;
    }
    if (lang === 'rust') {
      // Strip leading same-line attributes like `#[inline] pub fn compute() {}` (OT-31.19).
      line = line.replace(/^(?:#!?\[[^\]]*\]\s*)+/, '').trim();
      if (!line || line.startsWith('//')) continue;
    }
    const m = re?.exec(line);
    const sym = m?.[1] || m?.[2];
    if (sym && !symbols.includes(sym)) symbols.push(sym);
  }
  if (symbols.length === 0) {
    return {
      path,
      outcome: 'parsed_no_symbols',
      language: lang,
      symbols: [],
      reason: `Parsed with ${lang} parser; file defines 0 top-level symbols`,
    };
  }
  return {
    path,
    outcome: 'parsed_with_symbols',
    language: lang,
    symbols,
    reason: `Parsed with ${lang} parser; extracted ${symbols.length} symbol(s)`,
  };
}

/** OT-31.20 — Explain why a referenced file was excluded (or metadata-only) during scanning. */
export function explainScanExclusion(
  relPath: string,
  opts: {
    exists?: boolean;
    isSymlink?: boolean;
    sizeBytes?: number;
    gitignorePatterns?: readonly string[];
  } = {},
): ScanExclusionExplanation {
  const clean = relPath.trim().replace(/\\/g, '/').replace(/^(?:\.\/|\/)+/, '');
  if (!clean) {
    return {
      path: relPath,
      excluded: true,
      metadataOnly: false,
      ruleCode: 'invalid_path',
      explanation: 'Path is empty.',
      remediation: 'Provide a vault-relative file path.',
    };
  }
  const segs = clean.split('/');
  if (segs.includes('..')) {
    return {
      path: clean,
      excluded: true,
      metadataOnly: false,
      ruleCode: 'outside_vault_root',
      explanation: 'Path traverses outside the vault root (`..`), which the scanner blocks for confinement.',
      remediation: 'Move or copy the file inside the registered vault directory.',
    };
  }
  for (const dir of segs.slice(0, -1)) {
    if (dir.startsWith('.') || dir === 'node_modules') {
      return {
        path: clean,
        excluded: true,
        metadataOnly: false,
        ruleCode: 'skipped_directory',
        explanation: `Directory \`${dir}\` is excluded by the vault scanner.`,
        remediation: `Move the file out of \`${dir}/\` if it should be indexed.`,
      };
    }
  }
  const fileName = segs[segs.length - 1] ?? clean;
  const lcName = fileName.toLowerCase();
  if (fileName.startsWith('.')) {
    return {
      path: clean,
      excluded: true,
      metadataOnly: false,
      ruleCode: 'hidden_file',
      explanation: `Hidden dot-file \`${fileName}\` is skipped by the vault scanner.`,
      remediation: 'Rename the file without a leading dot to index it.',
    };
  }
  if (lcName === '.env' || lcName.startsWith('.env.') || /\.(?:pem|key|p12)$/i.test(lcName)) {
    return {
      path: clean,
      excluded: true,
      metadataOnly: false,
      ruleCode: 'secret_file',
      explanation: `\`${fileName}\` matches Otto’s secret-file safety filter and is never indexed.`,
      remediation: 'Keep credentials out of documentation vaults; reference Keychain keys instead.',
    };
  }
  if (opts.isSymlink) {
    return {
      path: clean,
      excluded: true,
      metadataOnly: false,
      ruleCode: 'symlink_skipped',
      explanation: 'Symbolic links are not followed during vault scanning to prevent root escapes.',
      remediation: 'Replace the symlink with a regular file inside the vault.',
    };
  }
  if (opts.exists === false) {
    return {
      path: clean,
      excluded: true,
      metadataOnly: false,
      ruleCode: 'missing_file',
      explanation: `File \`${clean}\` does not exist on disk under the vault root.`,
      remediation: 'Create the file or update the broken reference.',
    };
  }
  const MAX_FTS = 4 * 1024 * 1024;
  if (/\.md$/i.test(clean) && (opts.sizeBytes ?? 0) > MAX_FTS) {
    return {
      path: clean,
      excluded: false,
      metadataOnly: true,
      ruleCode: 'fts_size_cap',
      explanation: `File exceeds the 4 MiB full-text index cap (${opts.sizeBytes} bytes) and is indexed metadata-only.`,
      remediation: 'Split large generated notes into smaller linked documents.',
    };
  }
  if (!/\.md$/i.test(clean)) {
    return {
      path: clean,
      excluded: false,
      metadataOnly: true,
      ruleCode: 'non_markdown_asset',
      explanation: 'Non-Markdown files are tracked as attachments rather than full-text notes.',
      remediation: 'Link or embed it from a .md note to surface it in search.',
    };
  }
  return {
    path: clean,
    excluded: false,
    metadataOnly: false,
    ruleCode: 'included',
    explanation: 'File is eligible and included in full-text vault scanning (vault scanning does not apply .gitignore).',
    remediation: '',
  };
}

function upsertYamlKey(raw: string, updates: ReadonlyArray<[string, string]>): string {
  const m = /^---\r?\n([\s\S]*?)\r?\n(?:\.\.\.|---)(?:\r?\n|$)/.exec(raw);
  const lines = m ? m[1].split(/\r?\n/) : [];
  const body = m ? raw.slice(m[0].length) : raw;
  const out = [...lines];
  for (const [k, v] of updates) {
    const idx = out.findIndex((l) => l.startsWith(`${k}:`));
    if (idx >= 0) out[idx] = `${k}: ${v}`;
    else out.push(`${k}: ${v}`);
  }
  return `---\n${out.filter((l) => l.length > 0).join('\n')}\n---\n${body}`;
}

/** OT-31.23 — Mark an archived decision superseded by a newer note without losing body content. */
export function markDecisionSuperseded(
  archivedPath: string,
  archivedRaw: string,
  replacementPath: string,
  replacementRaw: string,
  reason = '',
  nowIso = new Date().toISOString().replace(/\.\d{3}Z$/, 'Z'),
): SupersedeDecisionResult {
  const normA = archivedPath.trim().replace(/\\/g, '/').replace(/^(?:\.\/|\/)+/, '').toLowerCase();
  const normR = replacementPath.trim().replace(/\\/g, '/').replace(/^(?:\.\/|\/)+/, '').toLowerCase();
  if (!normA || !normR || normA === normR) {
    throw new Error('replacementPath must differ from archivedPath (a decision cannot supersede itself)');
  }
  const repStem = stripMdExt(replacementPath);
  const archStem = stripMdExt(archivedPath);
  const supersededByLink = `[[${repStem}]]`;
  const archUpdates: Array<[string, string]> = [
    ['status', 'deprecated'],
    ['superseded_by', `"${supersededByLink}"`],
    ['superseded_at', `"${nowIso}"`],
  ];
  if (reason.trim()) archUpdates.push(['superseded_reason', `"${reason.trim()}"`]);
  let archivedUpdated = upsertYamlKey(archivedRaw, archUpdates);
  const banner = `> [!warning] Superseded by ${supersededByLink}`;
  if (!archivedUpdated.includes(banner)) {
    const m = /^---\r?\n[\s\S]*?\r?\n(?:\.\.\.|---)(?:\r?\n|$)/.exec(archivedUpdated);
    const prefix = m ? m[0] : '';
    const body = m ? archivedUpdated.slice(m[0].length) : archivedUpdated;
    archivedUpdated = `${prefix}${banner}\n\n${body}`;
  }
  const replacementUpdated = upsertYamlKey(replacementRaw, [
    ['supersedes', `["[[${archStem}]]"]`],
  ]);
  return { archivedUpdated, replacementUpdated, supersededByLink };
}

/** OT-31.24 — Link an operational incident back to a specific runbook step heading. */
export function linkIncidentToRunbookStep(
  incidentPath: string,
  incidentRaw: string,
  runbookPath: string,
  runbookRaw: string,
  stepHeading: string,
  incidentId = incidentPath,
  summary = '',
): {
  incidentUpdated: string;
  runbookUpdated: string;
  record: RunbookStepIncident;
} {
  const headings = Array.from(runbookRaw.matchAll(/^#{1,6}\s+(.+)$/gm)).map((m) => m[1].trim());
  const stepExists = headings.some((h) => h.toLowerCase() === stepHeading.trim().toLowerCase());
  const runbookStem = stripMdExt(runbookPath);
  const incidentStem = stripMdExt(incidentPath);
  const stepLink = `[[${runbookStem}#${stepHeading.trim()}]]`;

  let incidentUpdated = upsertYamlKey(incidentRaw, [
    ['runbook_step', `"${stepLink}"`],
    ['incident_id', `"${incidentId}"`],
  ]);
  // Check the BODY separately from frontmatter so `runbook_step:` header does
  // not suppress appending the navigable body link (OT-31.24).
  const fmM = /^---\r?\n[\s\S]*?\r?\n(?:\.\.\.|---)(?:\r?\n|$)/.exec(incidentUpdated);
  const bodyOnly = fmM ? incidentUpdated.slice(fmM[0].length) : incidentUpdated;
  if (!bodyOnly.includes(stepLink)) {
    incidentUpdated = `${incidentUpdated.replace(/\n*$/, '\n')}\n- Runbook step: ${stepLink}\n`;
  }
  const noteSummary = summary.trim() || `Incident ${incidentId} linked to ${stepHeading.trim()}`;
  const runbookUpdated = upsertYamlKey(runbookRaw, [
    ['incidents', `["[[${incidentStem}]] (${stepHeading.trim()})"]`],
  ]);
  return {
    incidentUpdated,
    runbookUpdated,
    record: {
      incidentPath,
      incidentId,
      runbookPath,
      stepHeading: stepHeading.trim(),
      summary: noteSummary,
      stepExists,
      missingTarget: stepExists ? null : `${runbookPath}#${stepHeading.trim()}`,
    },
  };
}

function slugAnchor(s: string): string {
  return s
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, '-')
    .replace(/^-+|-+$/g, '');
}

/** OT-31.25 — Build a printable offline HTML + Markdown bundle of selected linked procedures. */
export function buildOfflineProcedureBundle(
  notes: readonly VaultNoteSnapshot[],
  selectedPaths: readonly string[],
  existingVaultFiles: readonly string[],
  opts: { title?: string; includeLinkedDepth?: number; nowIso?: string } = {},
): OfflineProcedureBundle {
  const byPath = new Map(notes.map((n) => [n.path, n]));
  const allPaths = Array.from(new Set([...notes.map((n) => n.path), ...existingVaultFiles]));
  const depth = Math.max(0, Math.min(3, opts.includeLinkedDepth ?? 1));
  const bundleTitle = opts.title?.trim() || 'Offline Procedure Bundle';
  const generatedAt = opts.nowIso ?? new Date().toISOString().replace(/\.\d{3}Z$/, 'Z');

  const visited = new Set<string>();
  const ordered: VaultNoteSnapshot[] = [];
  const queue: Array<{ path: string; d: number }> = [];
  const missingSet = new Set<string>();

  for (const p of selectedPaths) {
    if (!visited.has(p)) {
      visited.add(p);
      queue.push({ path: p, d: 0 });
    }
  }
  while (queue.length > 0) {
    const cur = queue.shift()!;
    const note = byPath.get(cur.path);
    if (!note) {
      missingSet.add(cur.path);
      continue;
    }
    for (const link of extractLinksFromMarkdown(note.content)) {
      if (link.kind !== 'wiki' && link.kind !== 'md') continue;
      const dst = resolveVaultLink(note.path, link.rawTarget, allPaths);
      if (dst) {
        if (/\.md$/i.test(dst) && cur.d < depth && !visited.has(dst)) {
          visited.add(dst);
          queue.push({ path: dst, d: cur.d + 1 });
        }
      } else {
        missingSet.add(link.rawTarget);
      }
    }
    ordered.push(note);
  }

  const assetValidation = validateRelativeAssetLinks(ordered, allPaths);
  const pathToAnchor = new Map<string, string>();
  const documents = ordered.map((n, idx) => {
    const anchorId = `doc-${idx + 1}-${slugAnchor(stripMdExt(n.path))}`;
    pathToAnchor.set(n.path, anchorId);
    return {
      path: n.path,
      title: n.title ?? n.path,
      anchorId,
      verification: classifyVerificationStatus(n.frontmatter ?? {}),
    };
  });

  const resolveBundleAnchor = (srcPath: string, kind: 'wiki' | 'md', rawTarget: string): string | null => {
    const clean = rawTarget.split('#')[0]?.trim() ?? '';
    if (!clean) return null;
    if (kind === 'md') {
      const dir = srcPath.includes('/') ? srcPath.slice(0, srcPath.lastIndexOf('/')) : '';
      const cand = clean.startsWith('/') ? clean.slice(1) : normalizeVaultPath(dir, clean);
      if (!cand) return null;
      return pathToAnchor.get(cand) ?? pathToAnchor.get(`${cand}.md`) ?? null;
    }
    const resolved = resolveVaultLink(srcPath, clean, allPaths);
    return resolved ? (pathToAnchor.get(resolved) ?? null) : null;
  };

  const rewriteMarkdownLinks = (srcPath: string, body: string): string =>
    body
      .replace(/\[\[([^\]]+)\]\]/g, (full, inner: string) => {
        const [tPart, lPart] = inner.split('|');
        const target = (tPart ?? '').trim();
        const label = (lPart ?? tPart ?? '').trim();
        const anchor = resolveBundleAnchor(srcPath, 'wiki', target);
        return anchor ? `[${label}](#${anchor})` : full;
      })
      .replace(/(^|[^!])\[([^\]]+)\]\(([^)]+)\)/g, (full, pre: string, label: string, rawHref: string) => {
        const href = rawHref.trim().replace(/^<|>$/g, '');
        if (/^(?:https?:|mailto:|data:|otto:|#)/i.test(href)) return full;
        const anchor = resolveBundleAnchor(srcPath, 'md', href);
        return anchor ? `${pre}[${label}](#${anchor})` : full;
      });

  const missingTargets = Array.from(missingSet).sort();
  let markdown = `# ${bundleTitle}\n\nGenerated: ${generatedAt}\n\n## Table of Contents\n\n`;
  for (const doc of documents) {
    markdown += `- [${doc.title}](#${doc.anchorId}) (\`${doc.path}\`)\n`;
  }
  if (missingTargets.length > 0) {
    markdown += '\n## Missing Targets\n\n';
    for (const m of missingTargets) markdown += `- Missing target: \`${m}\`\n`;
  }
  for (let i = 0; i < ordered.length; i++) {
    const rawBody = ordered[i].content.replace(/^---\r?\n[\s\S]*?\r?\n(?:\.\.\.|---)(?:\r?\n|$)/, '').trim();
    const rewrittenBody = rewriteMarkdownLinks(ordered[i].path, rawBody);
    markdown += `\n---\n\n<a id="${documents[i].anchorId}"></a>\n# ${documents[i].title}\n\n_Source: \`${ordered[i].path}\`_\n\n${rewrittenBody}\n`;
  }

  const renderInline = (srcPath: string, line: string) =>
    escapeHtml(line)
      .replace(/\[\[([^\]]+)\]\]/g, (_full, inner: string) => {
        const [tPart, lPart] = inner.split('|');
        const target = (tPart ?? '').trim();
        const label = (lPart ?? tPart ?? '').trim();
        const anchor = resolveBundleAnchor(srcPath, 'wiki', target);
        return anchor
          ? `<a href="#${anchor}">${label}</a>`
          : `<span class="missing-target">${label} (missing target: ${target})</span>`;
      })
      .replace(/(^|[^!])\[([^\]]+)\]\(([^)]+)\)/g, (_full, pre: string, label: string, rawHref: string) => {
        const href = rawHref.trim();
        if (href.startsWith('#')) return `${pre}<a href="${href}">${label}</a>`;
        if (/^(?:https?:|mailto:|data:|otto:)/i.test(href)) {
          return `${pre}<a href="${href}" rel="noopener noreferrer">${label}</a>`;
        }
        const anchor = resolveBundleAnchor(srcPath, 'md', href);
        return anchor
          ? `${pre}<a href="#${anchor}">${label}</a>`
          : `${pre}<span class="missing-target">${label} (missing target: ${href})</span>`;
      });

  const tocHtml = documents
    .map((d) => `<li><a href="#${d.anchorId}">${escapeHtml(d.title)}</a> <span>(${escapeHtml(d.path)})</span></li>`)
    .join('\n');
  const missingHtml = missingTargets.length
    ? `<section class="missing-banner"><h2>Missing Targets</h2><ul>${missingTargets.map((m) => `<li>${escapeHtml(m)}</li>`).join('')}</ul></section>`
    : '';
  const bodyHtml = ordered
    .map((n, idx) => {
      const body = n.content.replace(/^---\r?\n[\s\S]*?\r?\n(?:\.\.\.|---)(?:\r?\n|$)/, '').trim();
      const paras = body
        .split(/\r?\n\r?\n/)
        .map((blk) => `<p>${renderInline(n.path, blk)}</p>`)
        .join('\n');
      return `<article class="procedure" id="${documents[idx].anchorId}"><h2>${escapeHtml(documents[idx].title)}</h2><p class="meta">${escapeHtml(n.path)} · ${documents[idx].verification}</p>${paras}</article>`;
    })
    .join('\n');

  const printableHtml = `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>${escapeHtml(bundleTitle)}</title>
<style>
body{font-family:-apple-system,BlinkMacSystemFont,sans-serif;max-width:840px;margin:2rem auto;padding:0 1.5rem;line-height:1.55}
.procedure{page-break-before:always;margin-top:2rem;border-top:1px solid currentColor;padding-top:1rem}
@media print{body{margin:0;max-width:none}}
</style>
</head>
<body>
<h1>${escapeHtml(bundleTitle)}</h1>
<p>Generated ${escapeHtml(generatedAt)}</p>
<nav><ol>${tocHtml}</ol></nav>
${missingHtml}
${bodyHtml}
</body>
</html>`;

  return {
    title: bundleTitle,
    generatedAt,
    documents,
    missingTargets,
    assetValidation,
    markdown,
    printableHtml,
  };
}
