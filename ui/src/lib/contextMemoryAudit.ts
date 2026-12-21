// Reference auditing, path-only disclosure, duplicate skill rule detection,
// provider-skip diagnostics, reference read tracking, and ignored file
// reporting (OT-07.09, 10, 13, 17, 18, 21).
import {
  MAX_CODEX_INLINE_BYTES,
  confineRelativePath,
  contentFingerprint,
  estimateTokens,
  loadProjectScopedRecord,
  saveProjectScopedRecord,
  type ContextProvider,
  type KeyValueStorage,
  type ProjectContextConfig,
  type SkillDoc,
} from './contextMemoryTypes.ts';
import { deliversContext } from './contextMemoryOrder.ts';

// ── OT-07.09 & OT-07.10: Missing Vault docs & path-only disclosure ──────────

export type ReferenceAuditStatus =
  | 'present'
  | 'missing_vault_doc'
  | 'missing_workspace_file'
  | 'external_url'
  | 'invalid_path';

export interface VaultReferenceAudit {
  workspaceId: string;
  reference: string;
  isVaultRef: boolean;
  vaultDocName: string | null;
  status: ReferenceAuditStatus;
  detail: string;
}

export interface ReferenceContribution {
  workspaceId: string;
  reference: string;
  mode: 'path_only' | 'inlined_excerpt' | 'full_body';
  pathOnly: boolean;
  inlinedBytes: number;
  reason: string;
}

export function parseVaultReference(raw: string): string | null {
  const trimmed = raw.trim();
  if (trimmed.startsWith('vault://')) {
    const rest = trimmed
      .slice('vault://'.length)
      .replace(/^\/+/, '')
      .replace(/[.,;:!?]+$/, '')
      .trim();
    if (!rest) return null;
    return rest.endsWith('.md') ? rest : `${rest}.md`;
  }
  if (trimmed.startsWith('[[') && trimmed.endsWith(']]') && trimmed.length > 4) {
    const inner = trimmed.slice(2, -2).split('|')[0].split('#')[0].trim();
    if (!inner) return null;
    return inner.endsWith('.md') ? inner : `${inner}.md`;
  }
  return null;
}

export function auditVaultReferences(
  cfg: ProjectContextConfig,
  existingVaultDocs: ReadonlySet<string>,
  existingWorkspaceFiles: ReadonlySet<string>,
): VaultReferenceAudit[] {
  const allRefs = new Set<string>(cfg.references);
  const inlineText = [cfg.extraContextMd, cfg.decisionsMd, cfg.memoryMd, cfg.goalMd]
    .filter(Boolean)
    .join('\n');
  for (const match of inlineText.matchAll(/\[\[([^\n\]]+)\]\]/g)) {
    allRefs.add(`[[${match[1].trim()}]]`);
  }
  for (const match of inlineText.matchAll(/vault:\/\/[^\s`)"',]+/g)) {
    const cleaned = match[0].replace(/[.,;:!?]+$/, '');
    if (cleaned.length > 'vault://'.length) allRefs.add(cleaned);
  }

  const out: VaultReferenceAudit[] = [];
  for (const reference of allRefs) {
    const trimmed = reference.trim();
    if (!trimmed) continue;
    if (trimmed.startsWith('http://') || trimmed.startsWith('https://')) {
      out.push({
        workspaceId: cfg.workspaceId,
        reference,
        isVaultRef: false,
        vaultDocName: null,
        status: 'external_url',
        detail: 'External URL reference (never fetched automatically)',
      });
      continue;
    }
    const vaultDoc = parseVaultReference(trimmed);
    if (vaultDoc !== null) {
      const safe = confineRelativePath(vaultDoc);
      if (!safe) {
        out.push({
          workspaceId: cfg.workspaceId,
          reference,
          isVaultRef: true,
          vaultDocName: vaultDoc,
          status: 'invalid_path',
          detail: 'Vault reference escapes the vault root and was rejected',
        });
      } else if (existingVaultDocs.has(safe)) {
        out.push({
          workspaceId: cfg.workspaceId,
          reference,
          isVaultRef: true,
          vaultDocName: safe,
          status: 'present',
          detail: `Vault document ${safe} exists`,
        });
      } else {
        out.push({
          workspaceId: cfg.workspaceId,
          reference,
          isVaultRef: true,
          vaultDocName: safe,
          status: 'missing_vault_doc',
          detail: `Missing Vault document ${safe} in workspace ${cfg.workspaceId}`,
        });
      }
      continue;
    }
    const safeFile = confineRelativePath(trimmed);
    if (!safeFile) {
      out.push({
        workspaceId: cfg.workspaceId,
        reference,
        isVaultRef: false,
        vaultDocName: null,
        status: 'invalid_path',
        detail: 'Reference escapes workspace root',
      });
    } else {
      const present = existingWorkspaceFiles.has(safeFile);
      out.push({
        workspaceId: cfg.workspaceId,
        reference,
        isVaultRef: false,
        vaultDocName: null,
        status: present ? 'present' : 'missing_workspace_file',
        detail: present
          ? `Workspace file ${safeFile} exists`
          : `Referenced file ${safeFile} was not found in ${cfg.workspaceId}`,
      });
    }
  }
  return out;
}

export function classifyReferenceContributions(
  cfg: ProjectContextConfig,
  provider: ContextProvider,
  inlinedBytesByRef: Readonly<Record<string, number>> = {},
  renderedBlockBytes = 0,
): ReferenceContribution[] {
  const out: ReferenceContribution[] = cfg.references.map((reference) => {
    const bytes = inlinedBytesByRef[reference] ?? 0;
    return {
      workspaceId: cfg.workspaceId,
      reference,
      mode: bytes > 0 ? 'inlined_excerpt' : 'path_only',
      pathOnly: bytes === 0,
      inlinedBytes: bytes,
      reason:
        bytes > 0
          ? `Inlined ${bytes} bytes into the context block`
          : 'Contributes only its path; Otto does not read or inline file contents automatically',
    };
  });
  for (const artifact of cfg.artifacts) {
    out.push({
      workspaceId: cfg.workspaceId,
      reference: artifact,
      mode: 'path_only',
      pathOnly: true,
      inlinedBytes: 0,
      reason: 'Workspace artifact contributes only its path/label',
    });
  }
  if (provider === 'codex' && renderedBlockBytes > MAX_CODEX_INLINE_BYTES) {
    out.push({
      workspaceId: cfg.workspaceId,
      reference: 'CONTEXT.md',
      mode: 'path_only',
      pathOnly: true,
      inlinedBytes: 0,
      reason: `Block (${renderedBlockBytes} bytes) exceeds Codex ${MAX_CODEX_INLINE_BYTES}-byte inline cap; Codex receives only a path pointer`,
    });
  }
  return out;
}

// ── OT-07.13: Highlight identical rules across installed skills ─────────────

export interface DuplicateSkillRule {
  normalizedRule: string;
  displayRule: string;
  occurrences: Array<{ skillName: string; sourcePath: string; line: number; rawText: string }>;
  redundantTokens: number;
}

const IMPERATIVE_RULE_LEADS = new Set([
  'never', 'always', 'avoid', 'prefer', 'require', 'must', 'do', "don’t", 'dont',
  'keep', 'use', 'run', 'verify', 'check', 'test', 'block', 'forbid', 'disallow',
  'allow', 'enforce', 'skip', 'stop', 'fail', 'validate', 'sanitize', 'escape',
  'redact', 'confirm', 'ask', 'wait', 'preserve', 'limit', 'cap', 'only', 'no',
]);

export function detectDuplicateSkillRules(skills: readonly SkillDoc[]): {
  duplicates: DuplicateSkillRule[];
  totalRedundantTokens: number;
} {
  const byNorm = new Map<
    string,
    Array<{ skillName: string; sourcePath: string; line: number; rawText: string }>
  >();

  for (const skill of skills) {
    const seenInSkill = new Set<string>();
    let inFence = false;
    let inFrontmatter = false;
    const lines = skill.body.split('\n');
    for (let i = 0; i < lines.length; i += 1) {
      const lineNo = i + 1;
      const trimmed = lines[i].trim();
      if (lineNo === 1 && trimmed === '---') {
        inFrontmatter = true;
        continue;
      }
      if (inFrontmatter) {
        if (trimmed === '---') inFrontmatter = false;
        continue;
      }
      if (trimmed.startsWith('```')) {
        inFence = !inFence;
        continue;
      }
      if (inFence || !trimmed || trimmed.startsWith('#')) continue;
      const core = trimmed.replace(/^(?:[-*•]|\d+[.)])\s+/, '').trim();
      if (core.endsWith(':')) continue;
      // Match apostrophes from typed and typeset rules identically.
      const words = core.replaceAll("'", '’')
        .split(/\s+/)
        .map((w) => w.replace(/^[^a-zA-Z0-9_’-]+|[^a-zA-Z0-9_’-]+$/g, '').toLowerCase())
        .filter(Boolean);
      const isShortImperative =
        words.length >= 2 && words.length <= 3 && IMPERATIVE_RULE_LEADS.has(words[0]);
      if (words.length < 4 && !isShortImperative) continue;
      const norm = words.join(' ');
      if (seenInSkill.has(norm)) continue;
      seenInSkill.add(norm);
      const list = byNorm.get(norm) ?? [];
      list.push({ skillName: skill.name, sourcePath: skill.sourcePath, line: lineNo, rawText: trimmed });
      byNorm.set(norm, list);
    }
  }

  const duplicates: DuplicateSkillRule[] = [];
  let totalRedundantTokens = 0;
  for (const [normalizedRule, occurrences] of byNorm.entries()) {
    const distinctSkills = new Set(occurrences.map((o) => o.skillName));
    if (distinctSkills.size < 2) continue;
    const displayRule = occurrences[0].rawText.replace(/^(?:[-*•]|\d+[.)])\s+/, '').trim();
    const redundantTokens = estimateTokens(displayRule) * (occurrences.length - 1);
    totalRedundantTokens += redundantTokens;
    duplicates.push({ normalizedRule, displayRule, occurrences, redundantTokens });
  }
  return { duplicates, totalRedundantTokens };
}

// ── OT-07.17: Identify provider adapters that skipped requested context ─────

export interface ProviderSkipDiagnostic {
  workspaceId: string;
  provider: ContextProvider;
  skippedEntirely: boolean;
  skippedItems: Array<{ itemKind: string; label: string; reason: string }>;
  recommendation: string;
}

export function diagnoseSkippedProviderContext(
  cfg: ProjectContextConfig,
  providers: readonly ContextProvider[],
  options: { namedCodexAccount?: boolean; agyPtyMode?: boolean; renderedBlockBytes?: number } = {},
): ProviderSkipDiagnostic[] {
  const blockBytes = options.renderedBlockBytes ?? 0;
  return providers.map((provider) => {
    const skippedItems: Array<{ itemKind: string; label: string; reason: string }> = [];
    let skippedEntirely = false;
    let recommendation = 'All requested workspace context is delivered.';

    if (provider === 'claude') {
      return { workspaceId: cfg.workspaceId, provider, skippedEntirely, skippedItems, recommendation };
    }
    if (provider === 'codex') {
      if (options.namedCodexAccount && cfg.skills.length > 0) {
        skippedItems.push({
          itemKind: 'native_skills',
          label: `Shadow CODEX_HOME skills (${cfg.skills.length})`,
          reason: 'Named Codex accounts keep their real CODEX_HOME; skills fall back to index paths.',
        });
      }
      if (blockBytes > MAX_CODEX_INLINE_BYTES) {
        skippedItems.push({
          itemKind: 'inline_instructions',
          label: 'Inline developer_instructions',
          reason: `Context exceeds ${MAX_CODEX_INLINE_BYTES}-byte inline cap; pointer only.`,
        });
      }
      skippedItems.push({
        itemKind: 'hooks',
        label: 'Activity hooks',
        reason: 'Codex does not consume Claude settings.json activity hooks.',
      });
      recommendation = 'Keep context under 4 KiB for inline delivery or use Claude for hooks.';
    } else if (provider === 'agy') {
      if (options.agyPtyMode) {
        skippedEntirely = true;
        skippedItems.push({
          itemKind: 'bundle',
          label: 'Out-of-tree bundle',
          reason: 'PTY agy skips bundle injection to preserve repo cwd; use ACP runtime mode.',
        });
        recommendation = 'Switch agy to structured ACP runtime to inject OTTO_AGY_CONTEXT_DIR.';
      } else {
        skippedItems.push({
          itemKind: 'hooks',
          label: 'Activity hooks',
          reason: 'Agy ACP does not consume Claude settings.json hooks.',
        });
        recommendation = 'Agy ACP delivers AGENTS.md and skills via systemPrompt.append.';
      }
    } else if (provider === 'gemini' || provider === 'muse') {
      const shared = (cfg.threadContextProviders ?? []).some(
        (p) => p.toLowerCase() === provider.toLowerCase(),
      );
      if (!shared) {
        skippedEntirely = true;
        skippedItems.push({
          itemKind: 'workspace_text',
          label: 'Workspace curated text',
          reason: `Threads workspace-text sharing is disabled for ${provider}.`,
        });
      }
      if (cfg.soulBody?.trim()) {
        skippedItems.push({ itemKind: 'soul', label: 'Soul', reason: `${provider} skips Otto souls.` });
      }
      if (cfg.skills.length > 0) {
        skippedItems.push({
          itemKind: 'skills',
          label: `Skills (${cfg.skills.length})`,
          reason: `${provider} skips library skills.`,
        });
      }
      if (cfg.includeMemory) {
        skippedItems.push({
          itemKind: 'memory',
          label: 'Automatic memory brief',
          reason: `${provider} skips automatic memory injection.`,
        });
      }
      recommendation = shared
        ? `Only curated Threads text reaches ${provider}; use Claude/Codex/Agy ACP for skills and memory.`
        : `Enable Threads sharing for ${provider} or switch to Claude/Codex/Agy ACP.`;
    } else if (!deliversContext(provider)) {
      skippedEntirely = true;
      skippedItems.push({
        itemKind: 'all_context',
        label: 'All requested workspace context',
        reason: `Provider ${provider} does not support Otto context bundles.`,
      });
      recommendation = 'Select a context-capable provider (claude, codex, agy ACP, grok, opencode, pi).';
    } else {
      skippedItems.push({
        itemKind: 'hooks',
        label: 'Activity hooks',
        reason: `${provider} does not support activity hooks.`,
      });
      recommendation = `${provider} delivers instructions; use Claude for hooks.`;
    }
    return { workspaceId: cfg.workspaceId, provider, skippedEntirely, skippedItems, recommendation };
  });
}

// ── OT-07.18: Show the last successful read of a linked reference ───────────

export type ReferenceReadStatus = 'fresh' | 'stale_content_changed' | 'missing_now' | 'never_read';

export interface ReferenceReadRecord {
  workspaceId: string;
  reference: string;
  lastReadAt: string;
  contentHash: string;
  byteSize: number;
  status: ReferenceReadStatus;
  currentHash: string | null;
}

export class ReferenceReadTracker {
  private readonly storage: KeyValueStorage;

  constructor(storage: KeyValueStorage) {
    this.storage = storage;
  }

  recordRead(
    workspaceId: string,
    reference: string,
    content: string,
    readAt = new Date().toISOString(),
  ): ReferenceReadRecord {
    const map = this.loadMap(workspaceId);
    const hash = contentFingerprint(content);
    const rec: ReferenceReadRecord = {
      workspaceId,
      reference,
      lastReadAt: readAt,
      contentHash: hash,
      byteSize: content.length,
      status: 'fresh',
      currentHash: hash,
    };
    map[reference] = rec;
    saveProjectScopedRecord(this.storage, 'ref_reads', workspaceId, map);
    return rec;
  }

  inspect(
    workspaceId: string,
    reference: string,
    currentContent: string | null,
  ): ReferenceReadRecord {
    const map = this.loadMap(workspaceId);
    const prev = map[reference];
    if (!prev || prev.workspaceId !== workspaceId) {
      return {
        workspaceId,
        reference,
        lastReadAt: '',
        contentHash: '',
        byteSize: 0,
        status: 'never_read',
        currentHash: null,
      };
    }
    if (currentContent === null) {
      return { ...prev, status: 'missing_now', currentHash: null };
    }
    const curHash = contentFingerprint(currentContent);
    return {
      ...prev,
      status: curHash === prev.contentHash ? 'fresh' : 'stale_content_changed',
      currentHash: curHash,
    };
  }

  private loadMap(workspaceId: string): Record<string, ReferenceReadRecord> {
    return loadProjectScopedRecord<Record<string, ReferenceReadRecord>>(
      this.storage,
      'ref_reads',
      workspaceId,
      {},
    );
  }
}

// ── OT-07.21: Expose ignored files with exclusion reasons ───────────────────

export type ExclusionReason =
  | 'git_ignored'
  | 'otto_ignored'
  | 'secret_pattern'
  | 'binary_file'
  | 'size_limit'
  | 'symlink';

export interface CandidateWorkspaceFile {
  path: string;
  byteSize: number;
  isBinary?: boolean;
  isSymlink?: boolean;
}

export interface IgnoredContextFile {
  workspaceId: string;
  path: string;
  reason: ExclusionReason;
  detail: string;
  matchedRule: string;
}

function matchIgnoreRule(relPath: string, rules: readonly string[]): string | null {
  const normalizedPath = relPath.replace(/^\/+/, '');
  const segments = normalizedPath.split('/');
  const fileName = segments[segments.length - 1] ?? normalizedPath;
  let matched: string | null = null;

  for (const rawRule of rules) {
    const trimmed = rawRule.trim();
    if (!trimmed || trimmed.startsWith('#')) continue;
    const negated = trimmed.startsWith('!');
    const body = negated ? trimmed.slice(1) : trimmed;
    const anchored = body.startsWith('/');
    const dirOnly = body.endsWith('/');
    const clean = body.replace(/^\/+|\/+$/g, '');
    if (!clean) continue;

    let hit = false;
    if (clean.startsWith('*.')) {
      const ext = clean.slice(1);
      hit = anchored
        ? segments.length === 1 && fileName.endsWith(ext)
        : fileName.endsWith(ext);
    } else if (anchored || clean.includes('/')) {
      hit = dirOnly
        ? normalizedPath === clean || normalizedPath.startsWith(`${clean}/`)
        : normalizedPath === clean || normalizedPath.startsWith(`${clean}/`);
    } else {
      hit =
        normalizedPath === clean ||
        fileName === clean ||
        normalizedPath.startsWith(`${clean}/`) ||
        segments.slice(0, -1).includes(clean);
    }

    if (hit) {
      matched = negated ? null : trimmed;
    }
  }
  return matched;
}

function matchSecretPattern(relPath: string): string | null {
  const fileName = (relPath.split('/').pop() ?? relPath).toLowerCase();
  if (fileName === '.env' || fileName.startsWith('.env.')) return '.env*';
  for (const suffix of ['.pem', '.key', '.p12', 'credentials.json', 'id_rsa', 'id_ed25519']) {
    if (fileName.endsWith(suffix)) return suffix.startsWith('.') ? `*${suffix}` : suffix;
  }
  return null;
}

export function collectIgnoredContextFiles(
  workspaceId: string,
  files: readonly CandidateWorkspaceFile[],
  options: { gitignoreRules?: readonly string[]; ottoignoreRules?: readonly string[]; maxBytes?: number } = {},
): IgnoredContextFile[] {
  const maxBytes = options.maxBytes ?? 256 * 1024;
  const ottoRules = options.ottoignoreRules ?? [];
  const gitRules = options.gitignoreRules ?? [];
  const ignored: IgnoredContextFile[] = [];

  for (const file of files) {
    if (file.isSymlink) {
      ignored.push({
        workspaceId,
        path: file.path,
        reason: 'symlink',
        detail: 'Symlinks are excluded to prevent escaping the workspace root',
        matchedRule: 'symlink-policy',
      });
      continue;
    }
    const ottoHit = matchIgnoreRule(file.path, ottoRules);
    if (ottoHit) {
      ignored.push({
        workspaceId,
        path: file.path,
        reason: 'otto_ignored',
        detail: `Excluded by .ottoignore rule ${ottoHit}`,
        matchedRule: ottoHit,
      });
      continue;
    }
    const gitHit = matchIgnoreRule(file.path, gitRules);
    if (gitHit) {
      ignored.push({
        workspaceId,
        path: file.path,
        reason: 'git_ignored',
        detail: `Excluded by .gitignore rule ${gitHit}`,
        matchedRule: gitHit,
      });
      continue;
    }
    const secretHit = matchSecretPattern(file.path);
    if (secretHit) {
      ignored.push({
        workspaceId,
        path: file.path,
        reason: 'secret_pattern',
        detail: `Excluded by secret-file guard (${secretHit})`,
        matchedRule: secretHit,
      });
      continue;
    }
    if (file.byteSize > maxBytes) {
      ignored.push({
        workspaceId,
        path: file.path,
        reason: 'size_limit',
        detail: `File size (${file.byteSize} bytes) exceeds ${maxBytes}-byte context cap`,
        matchedRule: `max_bytes=${maxBytes}`,
      });
      continue;
    }
    if (file.isBinary) {
      ignored.push({
        workspaceId,
        path: file.path,
        reason: 'binary_file',
        detail: 'Binary file cannot be injected as text context',
        matchedRule: 'binary-sniff',
      });
    }
  }
  return ignored;
}
