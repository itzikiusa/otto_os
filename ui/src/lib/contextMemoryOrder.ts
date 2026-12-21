// Provider instruction ordering, per-section token breakdown, user-request
// token budget reservation, one-turn optional document omission, and launched
// bundle comparison (OT-07.04, OT-07.05, OT-07.06, OT-07.15, OT-07.16).
import {
  DEFAULT_CONTEXT_WINDOW_TOKENS,
  DEFAULT_MIN_USER_REQUEST_TOKENS,
  DEFAULT_RESPONSE_HEADROOM_TOKENS,
  MAX_CODEX_INLINE_BYTES,
  contentFingerprint,
  estimateTokens,
  loadProjectScopedRecord,
  saveProjectScopedRecord,
  type ContextProvider,
  type ContextSectionBlock,
  type KeyValueStorage,
  type ProjectContextConfig,
} from './contextMemoryTypes.ts';

export const OPTIONAL_BACKGROUND_SECTIONS = [
  'extra_context',
  'workspace_memory',
  'references',
  'artifacts',
  'memory_brief',
  'repo_map',
] as const;

export function deliversContext(provider: ContextProvider): boolean {
  return (
    provider === 'claude' ||
    provider === 'codex' ||
    provider === 'agy' ||
    provider === 'grok' ||
    provider === 'opencode' ||
    provider === 'pi'
  );
}

function providerDeliveryMode(provider: ContextProvider, blockBytes: number): string {
  if (provider === 'claude') return 'append_system_prompt_file + native_skills + settings_hooks';
  if (provider === 'codex') {
    return blockBytes > MAX_CODEX_INLINE_BYTES
      ? 'codex_file_pointer + shadow_codex_home'
      : 'developer_instructions_inline + shadow_codex_home';
  }
  if (provider === 'agy') return 'acp_system_prompt_append (OTTO_AGY_CONTEXT_DIR)';
  if (provider === 'grok') return 'rules_flag + indexed_skills';
  if (provider === 'opencode') return 'opencode_config_instructions + indexed_skills';
  if (provider === 'pi') return 'append_system_prompt + skill_flag';
  if (provider === 'gemini' || provider === 'muse') return 'optional_threads_background_only';
  return 'unsupported_skipped';
}

function providerDeliveryChannel(provider: ContextProvider, sectionId: string): string {
  if (sectionId === 'native_skills') {
    if (provider === 'claude') return '--add-dir/.claude/skills';
    if (provider === 'agy') return 'OTTO_AGY_CONTEXT_DIR/.agents/skills';
    if (provider === 'pi') return '--skill/skills';
    return 'skills_dir';
  }
  if (sectionId === 'claude_hooks') return '--settings/settings.json';
  if (provider === 'claude') return '--append-system-prompt-file/CONTEXT.md';
  if (provider === 'codex') return '-c developer_instructions (CONTEXT.md)';
  if (provider === 'agy') return 'ACP systemPrompt.append (AGENTS.md)';
  if (provider === 'grok') return '--rules/CONTEXT.md';
  if (provider === 'opencode') return 'OPENCODE_CONFIG/CONTEXT.md';
  if (provider === 'pi') return '--append-system-prompt/CONTEXT.md';
  return 'skipped';
}

export function assembleProjectSections(
  cfg: ProjectContextConfig,
  provider: ContextProvider,
  omittedOptionalIds?: readonly string[],
): ContextSectionBlock[] {
  const sections: ContextSectionBlock[] = [];
  if (cfg.soulBody && cfg.soulBody.trim().length > 0) {
    const soulName = cfg.soulName ?? 'default';
    sections.push({
      id: 'soul',
      label: `Soul (${soulName})`,
      category: 'core',
      origin: `souls/${soulName}.md`,
      scope: 'global_soul',
      optional: false,
      priority: 1,
      markdown: `## Soul\n\n${cfg.soulBody.trimEnd()}`,
    });
  }

  const usesSkillIndex = provider === 'codex' || provider === 'grok' || provider === 'opencode';
  if (usesSkillIndex && cfg.skills.length > 0) {
    const body = cfg.skills
      .map(
        (s) =>
          `### ${s.name}\n\n${s.description.trim()}\n\nFull instructions: \`${s.sourcePath}\``,
      )
      .join('\n\n');
    sections.push({
      id: 'skills_index',
      label: `Skills Index (${cfg.skills.length})`,
      category: 'skills',
      origin: `${cfg.workspaceId}/skills`,
      scope: 'library',
      optional: false,
      priority: 2,
      markdown: `## Skills\n\n${body}`,
    });
  }

  if (cfg.extraContextMd?.trim()) {
    sections.push({
      id: 'extra_context',
      label: 'Context',
      category: 'workspace',
      origin: `${cfg.workspaceId}:extra_context_md`,
      scope: 'workspace_extra',
      optional: true,
      priority: 5,
      markdown: `## Context\n\n${cfg.extraContextMd.trim()}`,
    });
  }
  if (cfg.goalMd?.trim()) {
    sections.push({
      id: 'workspace_goal',
      label: 'Workspace goal',
      category: 'workspace',
      origin: `${cfg.workspaceId}:goal_md`,
      scope: 'workspace_goal',
      optional: false,
      priority: 3,
      markdown: `## Workspace goal\n\n${cfg.goalMd.trim()}`,
    });
  }
  if (cfg.memoryMd?.trim()) {
    sections.push({
      id: 'workspace_memory',
      label: 'Workspace memory',
      category: 'workspace',
      origin: `${cfg.workspaceId}:memory_md`,
      scope: 'workspace_memory',
      optional: true,
      priority: 6,
      markdown: `## Workspace memory\n\n${cfg.memoryMd.trim()}`,
    });
  }
  if (cfg.decisionsMd?.trim()) {
    sections.push({
      id: 'workspace_decisions',
      label: 'Workspace decisions',
      category: 'workspace',
      origin: `${cfg.workspaceId}:decisions_md`,
      scope: 'workspace_decisions',
      optional: false,
      priority: 2,
      markdown: `## Workspace decisions\n\n${cfg.decisionsMd.trim()}`,
    });
  }
  if (cfg.references.length > 0) {
    sections.push({
      id: 'references',
      label: 'Workspace references',
      category: 'references',
      origin: `${cfg.workspaceId}:references`,
      scope: 'workspace',
      optional: true,
      priority: 7,
      markdown: `## Workspace references\n\n${cfg.references.map((r) => `- ${r}`).join('\n')}`,
    });
  }
  if (cfg.artifacts.length > 0) {
    sections.push({
      id: 'artifacts',
      label: 'Workspace artifacts',
      category: 'references',
      origin: `${cfg.workspaceId}:artifacts`,
      scope: 'workspace',
      optional: true,
      priority: 7,
      markdown: `## Workspace artifacts\n\n${cfg.artifacts.map((a) => `- ${a}`).join('\n')}`,
    });
  }
  if (cfg.repoRulesMd?.trim()) {
    sections.push({
      id: 'repo_rules',
      label: 'Repo Rules (from code review)',
      category: 'rules',
      origin: `${cfg.workspaceId}:repo_rules_md`,
      scope: 'repo_rules',
      optional: false,
      priority: 3,
      markdown: `## Repo Rules (from code review)\n\n${cfg.repoRulesMd.trim()}`,
    });
  }
  if (cfg.includeMemory && cfg.memoryBriefMd?.trim()) {
    const trimmed = cfg.memoryBriefMd.trim();
    sections.push({
      id: 'memory_brief',
      label: 'Relevant Workspace Memory',
      category: 'memory',
      origin: `${cfg.workspaceId}:memories`,
      scope: 'memory',
      optional: true,
      priority: 8,
      markdown: trimmed.startsWith('## ') ? trimmed : `## Relevant Workspace Memory\n\n${trimmed}`,
    });
  }
  if (cfg.includeRepoMap && cfg.repoMapMd?.trim()) {
    sections.push({
      id: 'repo_map',
      label: 'Repo Map (most-referenced symbols)',
      category: 'background',
      origin: `${cfg.rootPath}:repomap`,
      scope: 'repo',
      optional: true,
      priority: 9,
      markdown: `## Repo Map (most-referenced symbols)\n\n\`\`\`\n${cfg.repoMapMd.trim()}\n\`\`\``,
    });
  }

  if (!omittedOptionalIds || omittedOptionalIds.length === 0) return sections;
  return applyOneTurnOmission(sections, omittedOptionalIds).kept;
}

// ── OT-07.04: Side-by-side provider instruction order preview ───────────────

export interface InstructionOrderItem {
  index: number;
  sectionId: string;
  title: string;
  category: string;
  origin: string;
  deliveryChannel: string;
  optional: boolean;
  lineCount: number;
  byteCount: number;
  estimatedTokens: number;
  stale: boolean;
  staleReason: string | null;
}

export interface ProviderInstructionOrder {
  workspaceId: string;
  rootPath: string;
  provider: ContextProvider;
  skipped: boolean;
  deliveryMode: string;
  instructionsFile: string | null;
  contextVersion: number;
  items: InstructionOrderItem[];
  totalTokens: number;
  totalLines: number;
  bundleHash: string;
}

export interface OrderDifference {
  sectionId: string;
  leftIndex: number | null;
  rightIndex: number | null;
  detail: string;
}

export interface SideBySideOrderPreview {
  workspaceId: string;
  left: ProviderInstructionOrder;
  right: ProviderInstructionOrder;
  differences: OrderDifference[];
}

export function previewProviderInstructionOrder(
  cfg: ProjectContextConfig,
  provider: ContextProvider,
  expectedLatestVersion?: number,
  omittedOptionalIds?: readonly string[],
): ProviderInstructionOrder {
  if (!deliversContext(provider)) {
    return {
      workspaceId: cfg.workspaceId,
      rootPath: cfg.rootPath,
      provider,
      skipped: true,
      deliveryMode: providerDeliveryMode(provider, 0),
      instructionsFile: null,
      contextVersion: cfg.contextVersion,
      items: [],
      totalTokens: 0,
      totalLines: 0,
      bundleHash: contentFingerprint(''),
    };
  }

  const sections = assembleProjectSections(cfg, provider, omittedOptionalIds);
  const versionStale =
    expectedLatestVersion !== undefined && cfg.contextVersion < expectedLatestVersion;
  const staleReason = versionStale
    ? `Workspace context v${cfg.contextVersion} is behind saved v${expectedLatestVersion}`
    : null;

  const items: InstructionOrderItem[] = sections.map((sec, idx) => ({
    index: idx + 1,
    sectionId: sec.id,
    title: sec.label,
    category: sec.category,
    origin: sec.origin,
    deliveryChannel: providerDeliveryChannel(provider, sec.id),
    optional: sec.optional,
    lineCount: sec.markdown.split('\n').length,
    byteCount: sec.markdown.length,
    estimatedTokens: estimateTokens(sec.markdown),
    stale: versionStale,
    staleReason,
  }));

  if ((provider === 'claude' || provider === 'agy' || provider === 'pi') && cfg.skills.length > 0) {
    const summary = `Native auto-loaded skills: ${cfg.skills.map((s) => s.name).join(', ')}`;
    items.push({
      index: items.length + 1,
      sectionId: 'native_skills',
      title: `Native Skills (${cfg.skills.length})`,
      category: 'skills',
      origin: `${cfg.workspaceId}/skills`,
      deliveryChannel: providerDeliveryChannel(provider, 'native_skills'),
      optional: false,
      lineCount: cfg.skills.length,
      byteCount: summary.length,
      estimatedTokens: estimateTokens(summary),
      stale: versionStale,
      staleReason,
    });
  }

  if (provider === 'claude') {
    items.push({
      index: items.length + 1,
      sectionId: 'claude_hooks',
      title: 'Activity Hooks (enforced)',
      category: 'hooks',
      origin: `${cfg.workspaceId}/settings.json`,
      deliveryChannel: providerDeliveryChannel(provider, 'claude_hooks'),
      optional: false,
      lineCount: 1,
      byteCount: 0,
      estimatedTokens: 0,
      stale: false,
      staleReason: null,
    });
  }

  const joined = sections.map((s) => s.markdown).join('\n\n');
  return {
    workspaceId: cfg.workspaceId,
    rootPath: cfg.rootPath,
    provider,
    skipped: false,
    deliveryMode: providerDeliveryMode(provider, joined.length),
    instructionsFile: provider === 'agy' ? 'AGENTS.md' : 'CONTEXT.md',
    contextVersion: cfg.contextVersion,
    items,
    totalTokens: items.reduce((acc, i) => acc + i.estimatedTokens, 0),
    totalLines: joined.length === 0 ? 0 : joined.split('\n').length,
    bundleHash: contentFingerprint(joined),
  };
}

export function previewProvidersSideBySide(
  cfg: ProjectContextConfig,
  leftProvider: ContextProvider,
  rightProvider: ContextProvider,
  expectedLatestVersion?: number,
): SideBySideOrderPreview {
  const left = previewProviderInstructionOrder(cfg, leftProvider, expectedLatestVersion);
  const right = previewProviderInstructionOrder(cfg, rightProvider, expectedLatestVersion);
  const leftMap = new Map(left.items.map((i) => [i.sectionId, i]));
  const rightMap = new Map(right.items.map((i) => [i.sectionId, i]));
  const seen = new Set<string>();
  const differences: OrderDifference[] = [];

  for (const id of [...leftMap.keys(), ...rightMap.keys()]) {
    if (seen.has(id)) continue;
    seen.add(id);
    const l = leftMap.get(id);
    const r = rightMap.get(id);
    if (l && r) {
      if (l.index !== r.index || l.deliveryChannel !== r.deliveryChannel) {
        differences.push({
          sectionId: id,
          leftIndex: l.index,
          rightIndex: r.index,
          detail: `${l.title}: #${l.index} (${l.deliveryChannel}) on ${left.provider} vs #${r.index} (${r.deliveryChannel}) on ${right.provider}`,
        });
      }
    } else if (l) {
      differences.push({
        sectionId: id,
        leftIndex: l.index,
        rightIndex: null,
        detail: `${l.title} is delivered only on ${left.provider}`,
      });
    } else if (r) {
      differences.push({
        sectionId: id,
        leftIndex: null,
        rightIndex: r.index,
        detail: `${r.title} is delivered only on ${right.provider}`,
      });
    }
  }
  return { workspaceId: cfg.workspaceId, left, right, differences };
}

// ── OT-07.05: Token consumption by individual context section ───────────────

export interface SectionTokenUsage {
  sectionId: string;
  label: string;
  category: string;
  bytes: number;
  lines: number;
  estimatedTokens: number;
  sharePct: number;
  optional: boolean;
}

export interface ContextTokenBreakdown {
  workspaceId: string;
  provider: ContextProvider;
  totalTokens: number;
  budgetTokens: number;
  overBudgetTokens: number;
  sections: SectionTokenUsage[];
}

export function computeSectionTokenBreakdown(
  cfg: ProjectContextConfig,
  provider: ContextProvider,
  budgetTokens = DEFAULT_CONTEXT_WINDOW_TOKENS -
    DEFAULT_MIN_USER_REQUEST_TOKENS -
    DEFAULT_RESPONSE_HEADROOM_TOKENS,
): ContextTokenBreakdown {
  const sections = assembleProjectSections(cfg, provider);
  const measured = sections.map((sec) => ({ sec, tokens: estimateTokens(sec.markdown) }));
  const totalTokens = measured.reduce((acc, m) => acc + m.tokens, 0);
  return {
    workspaceId: cfg.workspaceId,
    provider,
    totalTokens,
    budgetTokens,
    overBudgetTokens: Math.max(0, totalTokens - budgetTokens),
    sections: measured.map(({ sec, tokens }) => ({
      sectionId: sec.id,
      label: sec.label,
      category: sec.category,
      bytes: sec.markdown.length,
      lines: sec.markdown.split('\n').length,
      estimatedTokens: tokens,
      sharePct: totalTokens === 0 ? 0 : Math.round((tokens / totalTokens) * 1000) / 10,
      optional: sec.optional,
    })),
  };
}

// ── OT-07.06: Reserve a configurable minimum for the user’s actual request ──

export interface RequestBudgetReservation {
  contextWindowTokens: number;
  minUserRequestTokens: number;
  responseHeadroomTokens: number;
}

export interface BudgetedSectionOutcome {
  sectionId: string;
  label: string;
  originalTokens: number;
  finalTokens: number;
  kept: boolean;
  trimmed: boolean;
  dropped: boolean;
}

export interface BudgetedContextPlan {
  workspaceId: string;
  maxContextTokens: number;
  reservedUserRequestTokens: number;
  usedContextTokens: number;
  remainingForUserRequestTokens: number;
  trimmedSections: string[];
  droppedSections: string[];
  outcomes: BudgetedSectionOutcome[];
  renderedBlock: string;
}

export function applyRequestBudgetReservation(
  workspaceId: string,
  sections: readonly ContextSectionBlock[],
  reservation: RequestBudgetReservation,
): BudgetedContextPlan {
  const maxContext = Math.max(
    0,
    reservation.contextWindowTokens -
      reservation.minUserRequestTokens -
      reservation.responseHeadroomTokens,
  );
  const originalTokens = sections.map((s) => estimateTokens(s.markdown));
  const currentTokens = [...originalTokens];
  const markdowns: Array<string | null> = sections.map((s) => s.markdown);
  let total = currentTokens.reduce((a, b) => a + b, 0);

  const trimOrder = sections
    .map((sec, idx) => ({ sec, idx }))
    .sort((a, b) => {
      if (a.sec.optional !== b.sec.optional) return a.sec.optional ? -1 : 1;
      if (a.sec.priority !== b.sec.priority) return b.sec.priority - a.sec.priority;
      return b.idx - a.idx;
    });

  const trimmedSections: string[] = [];
  const droppedSections: string[] = [];

  for (const { sec, idx } of trimOrder) {
    if (total <= maxContext) break;
    const excess = total - maxContext;
    const secTokens = currentTokens[idx];
    if (secTokens === 0) continue;
    if (secTokens <= excess || secTokens - excess < 12) {
      total -= secTokens;
      currentTokens[idx] = 0;
      markdowns[idx] = null;
      droppedSections.push(sec.id);
    } else {
      const target = secTokens - excess;
      const marker = '\n_[trimmed to reserve user request budget]_';
      const contentBudget = Math.max(4, target - estimateTokens(marker));
      const keptLines: string[] = [];
      let used = 0;
      for (const line of sec.markdown.split('\n')) {
        const lt = Math.max(1, estimateTokens(line));
        if (used + lt > contentBudget) break;
        keptLines.push(line);
        used += lt;
      }
      const nextMd =
        keptLines.length > 0
          ? `${keptLines.join('\n')}${marker}`
          : `${sec.markdown.slice(0, Math.max(16, contentBudget * 3)).trimEnd()}${marker}`;
      const nextTokens = estimateTokens(nextMd);
      total = total - secTokens + nextTokens;
      currentTokens[idx] = nextTokens;
      markdowns[idx] = nextMd;
      trimmedSections.push(sec.id);
    }
  }

  const usedContextTokens = currentTokens.reduce((a, b) => a + b, 0);
  const remainingForUserRequestTokens = Math.max(
    0,
    reservation.contextWindowTokens - reservation.responseHeadroomTokens - usedContextTokens,
  );
  return {
    workspaceId,
    maxContextTokens: maxContext,
    reservedUserRequestTokens: reservation.minUserRequestTokens,
    usedContextTokens,
    remainingForUserRequestTokens,
    trimmedSections,
    droppedSections,
    outcomes: sections.map((sec, i) => ({
      sectionId: sec.id,
      label: sec.label,
      originalTokens: originalTokens[i],
      finalTokens: currentTokens[i],
      kept: markdowns[i] !== null,
      trimmed: markdowns[i] !== null && currentTokens[i] < originalTokens[i],
      dropped: markdowns[i] === null,
    })),
    renderedBlock: markdowns.filter((m): m is string => m !== null).join('\n\n'),
  };
}

// ── OT-07.15: One-turn omission of optional background documents ────────────

export interface OneTurnOmissionState {
  workspaceId: string;
  sessionId: string;
  omittedSections: string[];
  consumed: boolean;
}

export function applyOneTurnOmission(
  sections: readonly ContextSectionBlock[],
  omittedIds: readonly string[],
): { kept: ContextSectionBlock[]; omitted: string[] } {
  const omitSet = new Set(omittedIds.map((s) => s.trim().toLowerCase()));
  const kept: ContextSectionBlock[] = [];
  const omitted: string[] = [];
  for (const sec of sections) {
    if (sec.optional && omitSet.has(sec.id.toLowerCase())) {
      omitted.push(sec.id);
    } else {
      kept.push(sec);
    }
  }
  return { kept, omitted };
}

export class OneTurnOmissionManager {
  private readonly pending = new Map<string, OneTurnOmissionState>();

  schedule(
    workspaceId: string,
    sessionId: string,
    requestedIds: readonly string[],
  ): { state: OneTurnOmissionState; rejectedRequired: string[] } {
    const allowed = new Set<string>(OPTIONAL_BACKGROUND_SECTIONS);
    const omittedSections: string[] = [];
    const rejectedRequired: string[] = [];
    for (const id of requestedIds) {
      const norm = id.trim().toLowerCase();
      if (allowed.has(norm)) {
        if (!omittedSections.includes(norm)) omittedSections.push(norm);
      } else if (norm) {
        rejectedRequired.push(id);
      }
    }
    const state: OneTurnOmissionState = { workspaceId, sessionId, omittedSections, consumed: false };
    this.pending.set(`${workspaceId}::${sessionId}`, state);
    return { state, rejectedRequired };
  }

  consumeForTurn(workspaceId: string, sessionId: string): string[] {
    const key = `${workspaceId}::${sessionId}`;
    const entry = this.pending.get(key);
    if (!entry || entry.consumed) return [];
    entry.consumed = true;
    return [...entry.omittedSections];
  }
}

// ── OT-07.16: Compare materialized context to the last launched bundle ──────

export interface LaunchedBundleRecord {
  workspaceId: string;
  provider: ContextProvider;
  rootPath: string;
  contextVersion: number;
  contextHash: string;
  instructionsMd: string;
  launchedAt: string;
}

export interface BundleComparison {
  workspaceId: string;
  provider: ContextProvider;
  hasPreviousLaunch: boolean;
  changed: boolean;
  staleSinceLaunch: boolean;
  fromHash: string | null;
  toHash: string;
  addedSections: string[];
  removedSections: string[];
  modifiedSections: string[];
}

function parseMarkdownSections(md: string): Map<string, string> {
  const out = new Map<string, string>();
  let heading: string | null = null;
  let lines: string[] = [];
  for (const line of md.split('\n')) {
    if (line.startsWith('## ')) {
      if (heading !== null) out.set(heading, lines.join('\n').trim());
      heading = line.slice(3).trim();
      lines = [line];
    } else if (heading !== null) {
      lines.push(line);
    }
  }
  if (heading !== null) out.set(heading, lines.join('\n').trim());
  return out;
}

export function captureLaunchedBundle(
  cfg: ProjectContextConfig,
  provider: ContextProvider,
  storage?: KeyValueStorage,
): LaunchedBundleRecord {
  const instructionsMd = assembleProjectSections(cfg, provider)
    .map((s) => s.markdown)
    .join('\n\n');
  const record: LaunchedBundleRecord = {
    workspaceId: cfg.workspaceId,
    provider,
    rootPath: cfg.rootPath,
    contextVersion: cfg.contextVersion,
    contextHash: contentFingerprint(instructionsMd),
    instructionsMd,
    launchedAt: new Date().toISOString(),
  };
  if (storage) {
    saveProjectScopedRecord(storage, `launched:${provider}`, cfg.workspaceId, record);
  }
  return record;
}

export function compareWithLastLaunchedBundle(
  cfg: ProjectContextConfig,
  provider: ContextProvider,
  previous: LaunchedBundleRecord | null,
): BundleComparison {
  const currentMd = assembleProjectSections(cfg, provider)
    .map((s) => s.markdown)
    .join('\n\n');
  const toHash = contentFingerprint(currentMd);
  const validPrev = previous && previous.workspaceId === cfg.workspaceId ? previous : null;
  if (!validPrev) {
    return {
      workspaceId: cfg.workspaceId,
      provider,
      hasPreviousLaunch: false,
      changed: currentMd.trim().length > 0,
      staleSinceLaunch: false,
      fromHash: null,
      toHash,
      addedSections: [...parseMarkdownSections(currentMd).keys()],
      removedSections: [],
      modifiedSections: [],
    };
  }
  const prevSec = parseMarkdownSections(validPrev.instructionsMd);
  const nextSec = parseMarkdownSections(currentMd);
  const addedSections: string[] = [];
  const removedSections: string[] = [];
  const modifiedSections: string[] = [];
  for (const [h, body] of nextSec.entries()) {
    if (!prevSec.has(h)) addedSections.push(h);
    else if (prevSec.get(h) !== body) modifiedSections.push(h);
  }
  for (const h of prevSec.keys()) {
    if (!nextSec.has(h)) removedSections.push(h);
  }
  const changed = validPrev.contextHash !== toHash;
  return {
    workspaceId: cfg.workspaceId,
    provider,
    hasPreviousLaunch: true,
    changed,
    staleSinceLaunch: changed || cfg.contextVersion !== validPrev.contextVersion,
    fromHash: validPrev.contextHash,
    toHash,
    addedSections,
    removedSections,
    modifiedSections,
  };
}

export function loadLastLaunchedBundle(
  storage: KeyValueStorage,
  workspaceId: string,
  provider: ContextProvider,
): LaunchedBundleRecord | null {
  const empty = { workspaceId: '' } as LaunchedBundleRecord;
  const loaded = loadProjectScopedRecord(storage, `launched:${provider}`, workspaceId, empty);
  return loaded.workspaceId === workspaceId ? loaded : null;
}
