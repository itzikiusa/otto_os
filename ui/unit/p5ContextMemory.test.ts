// Pass 5 Workspace Context & Memory verification suite (OT-07.04 .. OT-07.25).
// Every test demonstrates the feature across two projects with overlapping
// filenames (`CLAUDE.md`, `src/config.ts`, `docs/architecture.md`, `README.md`)
// and different saved context, confirming project boundaries survive refresh
// and stale context is identifiable.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import {
  MemoryStorage,
  OneTurnOmissionManager,
  ReferenceReadTracker,
  acceptTranscriptCorrection,
  applyRequestBudgetReservation,
  assembleProjectSections,
  auditVaultReferences,
  captureLaunchedBundle,
  classifyReferenceContributions,
  collectIgnoredContextFiles,
  compareWithLastLaunchedBundle,
  computeSectionTokenBreakdown,
  contentFingerprint,
  createPrivateScratchNote,
  createTaskProposedMemory,
  detectDuplicateSkillRules,
  detectParentChildContextDrift,
  diagnoseSkippedProviderContext,
  endorseCanonicalDecision,
  estimateRepeatedInjectionCost,
  expireDecisionsForRelease,
  explainRecallSearchTerms,
  filterRecalledExamples,
  isCanonicalDecision,
  isExcludedFromInjection,
  loadLastLaunchedBundle,
  loadProjectMemories,
  markDecisionTemporary,
  mergeEquivalentNotesWithHistory,
  nominateCanonicalDecision,
  previewProvidersSideBySide,
  proposeTranscriptCorrection,
  rehearseLocalRecall,
  saveProjectMemories,
  type AgentContextFingerprint,
  type ProjectContextConfig,
  type SkillDoc,
  type WorkspaceMemoryRecord,
} from '../src/lib/contextMemory.ts';

function makeDualProjects(): { alpha: ProjectContextConfig; beta: ProjectContextConfig } {
  const sharedRuleSkillA: SkillDoc = {
    name: 'release-ops',
    description: 'Release guardrails for shipping services.',
    sourcePath: '/lib/skills/release-ops/SKILL.md',
    body: [
      '---',
      'description: Release guardrails',
      '---',
      '- Always run integration tests before tagging a release.',
      '- Keep migration files append-only.',
    ].join('\n'),
  };
  const sharedRuleSkillB: SkillDoc = {
    name: 'ci-hygiene',
    description: 'Continuous integration verification rules.',
    sourcePath: '/lib/skills/ci-hygiene/SKILL.md',
    body: [
      '---',
      'description: CI hygiene',
      '---',
      '- Always run integration tests before tagging a release.',
      '- Never silence failing type checks.',
    ].join('\n'),
  };

  const alpha: ProjectContextConfig = {
    workspaceId: 'ws-alpha',
    projectName: 'Alpha Payments',
    rootPath: '/repos/alpha',
    contextVersion: 2,
    soulName: 'calm-staff',
    soulBody: 'Verify every change against Alpha Payments invariants.',
    skills: [sharedRuleSkillA, sharedRuleSkillB],
    extraContextMd: 'Alpha uses Rust + SQLite WAL mode. Refer to [[Runbook]] and vault://ADR-001.',
    goalMd: 'Ship zero-downtime payout settlement.',
    memoryMd: 'Alpha sandbox runs on port 7701.',
    decisionsMd: 'Alpha: deploy only via blue/green swap.',
    repoRulesMd: 'Never unwrap() in request handlers.',
    references: ['src/config.ts', 'docs/architecture.md', 'vault://ADR-001', 'vault://MissingAlphaDoc'],
    artifacts: ['dist/alpha-report.json'],
    includeMemory: true,
    includeRepoMap: true,
    repoMapMd: 'src/config.ts: loadAlphaConfig\nsrc/payouts.rs: settleBatch\n'.repeat(40),
    memoryBriefMd: '- [decision] **Use SQLite WAL** — Enable WAL on Alpha DB.',
    threadContextProviders: [],
  };

  const beta: ProjectContextConfig = {
    workspaceId: 'ws-beta',
    projectName: 'Beta Storefront',
    rootPath: '/repos/beta',
    contextVersion: 5,
    soulName: 'frontend-lead',
    soulBody: 'Keep Beta Storefront fast, accessible, and RTL-safe.',
    skills: [sharedRuleSkillB],
    extraContextMd: 'Beta uses TypeScript + Edge CDN. Refer to vault://BetaDesignSystem.',
    goalMd: 'Maintain 99.95% checkout uptime.',
    memoryMd: 'Beta preview runs on port 5173.',
    decisionsMd: 'Beta: roll out via 5% canary rings.',
    repoRulesMd: 'Never use raw hex colors in components.',
    references: ['src/config.ts', 'docs/architecture.md', 'vault://BetaDesignSystem'],
    artifacts: ['dist/beta-bundle.json'],
    includeMemory: true,
    includeRepoMap: false,
    memoryBriefMd: '- [decision] **Edge caching** — Cache product pages for 60s.',
    threadContextProviders: ['gemini'],
  };

  return { alpha, beta };
}

function makeMemory(overrides: Partial<WorkspaceMemoryRecord>): WorkspaceMemoryRecord {
  const now = '2026-12-20T12:00:00Z';
  return {
    id: overrides.id ?? 'mem-1',
    workspaceId: overrides.workspaceId ?? 'ws-alpha',
    recordType: overrides.recordType ?? 'item',
    kind: overrides.kind ?? 'decision',
    title: overrides.title ?? 'Default decision',
    body: overrides.body ?? 'Default decision body',
    tags: overrides.tags ?? [],
    entities: overrides.entities ?? [],
    sourceKind: overrides.sourceKind ?? 'manual',
    sourceRef: overrides.sourceRef,
    visibility: overrides.visibility ?? 'shared',
    state: overrides.state ?? 'accepted',
    active: overrides.active ?? true,
    version: overrides.version ?? 1,
    confidence: overrides.confidence ?? 0.9,
    salience: overrides.salience ?? 0.9,
    createdBy: overrides.createdBy ?? 'alice',
    createdAt: overrides.createdAt ?? now,
    updatedAt: overrides.updatedAt ?? now,
    accessCount: overrides.accessCount ?? 0,
    language: overrides.language,
    repository: overrides.repository,
    excludeFromInjection: overrides.excludeFromInjection,
    canonical: overrides.canonical,
    sourceTask: overrides.sourceTask,
    temporaryUntilRelease: overrides.temporaryUntilRelease,
    decisionHistory: overrides.decisionHistory,
    transcriptCorrection: overrides.transcriptCorrection,
  };
}

test('OT-07.04: preview final instruction order for two providers side by side across two projects', () => {
  const { alpha, beta } = makeDualProjects();
  const cmpAlpha = previewProvidersSideBySide(alpha, 'claude', 'codex', 3); // v2 < v3 -> stale
  const cmpBeta = previewProvidersSideBySide(beta, 'claude', 'codex', 5); // v5 == v5 -> fresh

  assert.equal(cmpAlpha.workspaceId, 'ws-alpha');
  assert.equal(cmpBeta.workspaceId, 'ws-beta');
  assert.notEqual(cmpAlpha.left.bundleHash, cmpBeta.left.bundleHash);
  assert.ok(cmpAlpha.left.items.some((i) => i.sectionId === 'native_skills'));
  assert.ok(cmpAlpha.right.items.some((i) => i.sectionId === 'skills_index'));
  assert.ok(cmpAlpha.differences.some((d) => d.sectionId === 'skills_index'));
  assert.ok(cmpAlpha.left.items.some((i) => i.stale && i.staleReason?.includes('behind saved v3')));
  assert.ok(cmpBeta.left.items.every((i) => !i.stale));
});

test('OT-07.05: show token consumption by individual context section with exact sum and project isolation', () => {
  const { alpha, beta } = makeDualProjects();
  const alphaBreakdown = computeSectionTokenBreakdown(alpha, 'codex', 4_000);
  const betaBreakdown = computeSectionTokenBreakdown(beta, 'codex', 4_000);

  assert.equal(alphaBreakdown.workspaceId, 'ws-alpha');
  assert.equal(betaBreakdown.workspaceId, 'ws-beta');
  assert.equal(
    alphaBreakdown.sections.reduce((acc, s) => acc + s.estimatedTokens, 0),
    alphaBreakdown.totalTokens,
  );
  assert.ok(alphaBreakdown.totalTokens > betaBreakdown.totalTokens);
  assert.ok(alphaBreakdown.sections.some((s) => s.sectionId === 'repo_map' && s.estimatedTokens > 0));
  assert.ok(!betaBreakdown.sections.some((s) => s.sectionId === 'repo_map'));
});

test('OT-07.06: reserve configurable minimum tokens for user actual request', () => {
  const { alpha } = makeDualProjects();
  const sections = assembleProjectSections(alpha, 'codex');
  const plan = applyRequestBudgetReservation(alpha.workspaceId, sections, {
    contextWindowTokens: 1_000,
    minUserRequestTokens: 600,
    responseHeadroomTokens: 200,
  });

  assert.equal(plan.maxContextTokens, 200);
  assert.ok(plan.usedContextTokens <= 200);
  assert.ok(plan.remainingForUserRequestTokens >= 600);
  assert.ok(plan.droppedSections.includes('repo_map') || plan.trimmedSections.includes('repo_map'));
  assert.ok(plan.renderedBlock.includes('## Soul'));
  assert.ok(plan.renderedBlock.includes('## Workspace decisions'));
});

test('OT-07.07: nominate and endorse canonical decisions within shared memory with project boundary survival across refresh', () => {
  const storage = new MemoryStorage();
  const alphaDec = makeMemory({
    id: 'a-dec',
    workspaceId: 'ws-alpha',
    title: 'Use SQLite WAL on Alpha',
    body: 'Alpha always enables SQLite WAL.',
    visibility: 'shared',
  });
  const privateDraft = makeMemory({
    id: 'a-priv',
    workspaceId: 'ws-alpha',
    visibility: 'private',
    title: 'Personal note',
  });
  assert.throws(() => nominateCanonicalDecision(privateDraft, 'alice', 'Should fail'));

  const nominated = nominateCanonicalDecision(alphaDec, 'alice', 'Avoid lock contention', 2);
  assert.equal(isCanonicalDecision(nominated), false);
  const canonical = endorseCanonicalDecision(nominated, 'bob');
  assert.equal(isCanonicalDecision(canonical), true);

  const betaDec = makeMemory({
    id: 'b-dec',
    workspaceId: 'ws-beta',
    title: 'Beta CDN policy',
    visibility: 'shared',
  });
  saveProjectMemories(storage, 'ws-alpha', [canonical]);
  saveProjectMemories(storage, 'ws-beta', [betaDec]);

  const reloadedAlpha = loadProjectMemories(storage, 'ws-alpha');
  const reloadedBeta = loadProjectMemories(storage, 'ws-beta');
  assert.equal(reloadedAlpha.length, 1);
  assert.equal(isCanonicalDecision(reloadedAlpha[0]), true);
  assert.equal(reloadedBeta.length, 1);
  assert.equal(isCanonicalDecision(reloadedBeta[0]), false);
});

test('OT-07.08: record source task behind a proposed memory and preserve across refresh', () => {
  const storage = new MemoryStorage();
  const proposed = createTaskProposedMemory({
    workspaceId: 'ws-alpha',
    title: 'Idempotent payout retries',
    body: 'Always include Idempotency-Key header on POST /payouts.',
    recordedBy: 'alice',
    taskId: 'PAY-412',
    taskTitle: 'Prevent duplicate settlement retries',
    sessionId: 'sess-alpha-1',
    url: 'https://jira.example/browse/PAY-412',
  });
  assert.equal(proposed.state, 'suggested');
  assert.equal(proposed.sourceTask?.taskId, 'PAY-412');

  saveProjectMemories(storage, 'ws-alpha', [proposed]);
  const reloaded = loadProjectMemories(storage, 'ws-alpha');
  assert.equal(reloaded[0].sourceTask?.taskTitle, 'Prevent duplicate settlement retries');
  assert.equal(loadProjectMemories(storage, 'ws-beta').length, 0);
});

test('OT-07.09: flag references that name missing Vault documents per project', () => {
  const { alpha, beta } = makeDualProjects();
  const alphaVault = new Set(['ADR-001.md']); // MissingAlphaDoc.md and Runbook.md are missing
  const betaVault = new Set(['BetaDesignSystem.md']);
  const commonFiles = new Set(['src/config.ts', 'docs/architecture.md']);

  const alphaAudit = auditVaultReferences(alpha, alphaVault, commonFiles);
  const betaAudit = auditVaultReferences(beta, betaVault, commonFiles);

  assert.ok(alphaAudit.some((a) => a.reference === 'vault://ADR-001' && a.status === 'present'));
  assert.ok(
    alphaAudit.some((a) => a.reference === 'vault://MissingAlphaDoc' && a.status === 'missing_vault_doc'),
  );
  assert.ok(
    alphaAudit.some((a) => a.reference === '[[Runbook]]' && a.status === 'missing_vault_doc'),
  );
  assert.ok(betaAudit.every((a) => a.status === 'present'));
});

test('OT-07.10: show when a reference contributes only its path', () => {
  const { alpha } = makeDualProjects();
  const contributions = classifyReferenceContributions(
    alpha,
    'codex',
    { 'docs/architecture.md': 512 },
    5_000,
  );
  const configRef = contributions.find((c) => c.reference === 'src/config.ts');
  const archRef = contributions.find((c) => c.reference === 'docs/architecture.md');
  const codexBlock = contributions.find((c) => c.reference === 'CONTEXT.md');

  assert.equal(configRef?.pathOnly, true);
  assert.equal(configRef?.mode, 'path_only');
  assert.equal(archRef?.pathOnly, false);
  assert.equal(archRef?.inlinedBytes, 512);
  assert.equal(codexBlock?.pathOnly, true);
});

test('OT-07.11: private scratch note is excluded from future injection and isolated to owner/project', () => {
  const storage = new MemoryStorage();
  const scratch = createPrivateScratchNote({
    workspaceId: 'ws-alpha',
    owner: 'alice',
    title: 'Alpha debug scratch',
    body: 'Investigate flaky settlement test on local laptop.',
  });
  const shared = makeMemory({
    id: 'a-shared',
    workspaceId: 'ws-alpha',
    title: 'Settlement retry window',
    body: 'Retry failed settlement jobs up to 3 times.',
  });
  assert.equal(isExcludedFromInjection(scratch), true);

  saveProjectMemories(storage, 'ws-alpha', [scratch, shared]);
  const reloaded = loadProjectMemories(storage, 'ws-alpha');
  const rehearsal = rehearseLocalRecall(reloaded, {
    workspaceId: 'ws-alpha',
    prompt: 'settlement retry flaky test',
    viewer: 'alice',
  });
  assert.ok(rehearsal.selected.some((h) => h.memoryId === shared.id));
  assert.ok(!rehearsal.selected.some((h) => h.memoryId === scratch.id));
  assert.ok(
    rehearsal.skipped.some(
      (h) => h.memoryId === scratch.id && h.excludedReason?.includes('private scratch'),
    ),
  );
});

test('OT-07.12: filter recalled examples by language and repository across overlapping filenames', () => {
  const alphaRust = makeMemory({
    id: 'ex-alpha-rs',
    workspaceId: 'ws-alpha',
    title: 'Load src/config.ts schema in Alpha',
    body: '```rust\nlet cfg = load_config("src/config.ts")?;\n```',
    tags: ['lang:rust', 'repo:alpha-payments'],
  });
  const betaTs = makeMemory({
    id: 'ex-beta-ts',
    workspaceId: 'ws-beta',
    title: 'Load src/config.ts schema in Beta',
    body: '```ts\nconst cfg = parseConfig("src/config.ts");\n```',
    tags: ['lang:typescript', 'repo:beta-storefront'],
  });

  const filtered = filterRecalledExamples([alphaRust, betaTs], {
    language: 'ts',
    repository: 'beta-storefront',
  });
  assert.equal(filtered.length, 1);
  assert.equal(filtered[0].id, 'ex-beta-ts');
});

test('OT-07.13: highlight identical rules supplied by multiple installed skills', () => {
  const { alpha, beta } = makeDualProjects();
  const alphaReport = detectDuplicateSkillRules(alpha.skills);
  const betaReport = detectDuplicateSkillRules(beta.skills);

  assert.equal(alphaReport.duplicates.length, 1);
  assert.equal(alphaReport.duplicates[0].occurrences.length, 2);
  assert.ok(alphaReport.totalRedundantTokens > 0);
  assert.equal(betaReport.duplicates.length, 0);
});

test('OT-07.14: mark a decision as temporary until a release lands and flag stale once landed', () => {
  const storage = new MemoryStorage();
  const alphaTemp = markDecisionTemporary(
    makeMemory({
      id: 'a-temp',
      workspaceId: 'ws-alpha',
      title: 'Use legacy pricing v1 endpoint',
      body: 'Route calls to /v1/pricing until v2.4.0 lands.',
    }),
    'v2.4.0',
    'alice',
    'v2 pricing migration',
  );
  const betaTemp = markDecisionTemporary(
    makeMemory({
      id: 'b-temp',
      workspaceId: 'ws-beta',
      title: 'Keep legacy cart cookie',
      body: 'Keep v1 cart cookie until v3.0.0.',
    }),
    'v3.0.0',
    'bob',
  );

  saveProjectMemories(storage, 'ws-alpha', [alphaTemp]);
  saveProjectMemories(storage, 'ws-beta', [betaTemp]);

  // v2.3.9 does not expire v2.4.0.
  const before = expireDecisionsForRelease(loadProjectMemories(storage, 'ws-alpha'), 'ws-alpha', 'v2.3.9');
  assert.equal(before.expiredIds.length, 0);

  // v2.4.0 expires Alpha's temporary decision without affecting Beta's v3.0.0.
  const afterAlpha = expireDecisionsForRelease(loadProjectMemories(storage, 'ws-alpha'), 'ws-alpha', 'v2.4.0');
  assert.deepEqual(afterAlpha.expiredIds, ['a-temp']);
  assert.equal(afterAlpha.updated[0].state, 'stale');
  assert.equal(afterAlpha.updated[0].temporaryUntilRelease?.status, 'expired_on_release');

  const afterBeta = expireDecisionsForRelease(loadProjectMemories(storage, 'ws-beta'), 'ws-beta', 'v2.4.0');
  assert.equal(afterBeta.expiredIds.length, 0);
});

test('OT-07.15: allow one-turn omission of optional background documents and restore next turn', () => {
  const { alpha } = makeDualProjects();
  const mgr = new OneTurnOmissionManager();
  const { state, rejectedRequired } = mgr.schedule('ws-alpha', 'sess-1', [
    'references',
    'repo_map',
    'soul',
    'workspace_decisions',
  ]);
  assert.deepEqual(state.omittedSections, ['references', 'repo_map']);
  assert.deepEqual(rejectedRequired, ['soul', 'workspace_decisions']);

  // Turn 1 omits optional background docs while preserving required soul/decisions.
  const turn1Omit = mgr.consumeForTurn('ws-alpha', 'sess-1');
  const turn1Sections = assembleProjectSections(alpha, 'claude', turn1Omit);
  assert.ok(!turn1Sections.some((s) => s.id === 'references'));
  assert.ok(!turn1Sections.some((s) => s.id === 'repo_map'));
  assert.ok(turn1Sections.some((s) => s.id === 'soul'));
  assert.ok(turn1Sections.some((s) => s.id === 'workspace_decisions'));

  // Turn 2 automatically restores optional background documents.
  const turn2Omit = mgr.consumeForTurn('ws-alpha', 'sess-1');
  assert.deepEqual(turn2Omit, []);
  const turn2Sections = assembleProjectSections(alpha, 'claude', turn2Omit);
  assert.ok(turn2Sections.some((s) => s.id === 'references'));
  assert.ok(turn2Sections.some((s) => s.id === 'repo_map'));
});

test('OT-07.16: compare materialized context to last launched bundle across refresh and project boundaries', () => {
  const storage = new MemoryStorage();
  const { alpha, beta } = makeDualProjects();
  captureLaunchedBundle(alpha, 'claude', storage);
  captureLaunchedBundle(beta, 'claude', storage);

  // Edit Alpha context after launch, then reload persisted bundles (simulating refresh).
  const alphaUpdated: ProjectContextConfig = {
    ...alpha,
    contextVersion: 3,
    decisionsMd: 'Alpha: deploy via canary ring with automatic rollback.',
    artifacts: [...alpha.artifacts, 'dist/alpha-sbom.json'],
  };
  const alphaCmp = compareWithLastLaunchedBundle(
    alphaUpdated,
    'claude',
    loadLastLaunchedBundle(storage, 'ws-alpha', 'claude'),
  );
  const betaCmp = compareWithLastLaunchedBundle(
    beta,
    'claude',
    loadLastLaunchedBundle(storage, 'ws-beta', 'claude'),
  );

  assert.equal(alphaCmp.hasPreviousLaunch, true);
  assert.equal(alphaCmp.changed, true);
  assert.equal(alphaCmp.staleSinceLaunch, true);
  assert.ok(alphaCmp.modifiedSections.includes('Workspace decisions'));
  assert.equal(betaCmp.changed, false);
  assert.equal(betaCmp.staleSinceLaunch, false);
});

test('OT-07.17: identify provider adapters that skipped requested context', () => {
  const { alpha, beta } = makeDualProjects();
  const alphaDiags = diagnoseSkippedProviderContext(alpha, ['claude', 'gemini', 'agy', 'shell'], {
    agyPtyMode: true,
    renderedBlockBytes: 2_048,
  });
  const betaDiags = diagnoseSkippedProviderContext(beta, ['gemini']);

  const alphaGemini = alphaDiags.find((d) => d.provider === 'gemini');
  const betaGemini = betaDiags.find((d) => d.provider === 'gemini');
  const alphaClaude = alphaDiags.find((d) => d.provider === 'claude');
  const alphaAgy = alphaDiags.find((d) => d.provider === 'agy');

  assert.equal(alphaGemini?.skippedEntirely, true);
  assert.equal(betaGemini?.skippedEntirely, false); // Beta opted into Threads sharing for Gemini
  assert.ok(betaGemini?.skippedItems.some((i) => i.itemKind === 'skills'));
  assert.equal(alphaAgy?.skippedEntirely, true);
  assert.equal(alphaClaude?.skippedItems.length, 0);
});

test('OT-07.18: show last successful read of a linked reference with refresh-safe project isolation and staleness', () => {
  const storage = new MemoryStorage();
  const trackerA = new ReferenceReadTracker(storage);
  trackerA.recordRead('ws-alpha', 'src/config.ts', 'export const PROJECT = "alpha-v1";', '2026-12-20T10:00:00Z');
  trackerA.recordRead('ws-beta', 'src/config.ts', 'export const PROJECT = "beta-v1";', '2026-12-20T10:05:00Z');

  // Re-instantiate tracker after simulated page refresh.
  const reloadedTracker = new ReferenceReadTracker(storage);
  const alphaStale = reloadedTracker.inspect(
    'ws-alpha',
    'src/config.ts',
    'export const PROJECT = "alpha-v2";',
  );
  const betaFresh = reloadedTracker.inspect(
    'ws-beta',
    'src/config.ts',
    'export const PROJECT = "beta-v1";',
  );

  assert.equal(alphaStale.lastReadAt, '2026-12-20T10:00:00Z');
  assert.equal(alphaStale.status, 'stale_content_changed');
  assert.notEqual(alphaStale.currentHash, alphaStale.contentHash);
  assert.equal(betaFresh.status, 'fresh');
  assert.equal(betaFresh.lastReadAt, '2026-12-20T10:05:00Z');
});

test('OT-07.19 & OT-07.20: rehearse recall locally with zero mutations and explain search terms per recalled memory', () => {
  const alphaMem = makeMemory({
    id: 'a-wal',
    workspaceId: 'ws-alpha',
    title: 'Payout settlement idempotency',
    body: 'Use Redis idempotency lock before settlement dispatch in Alpha.',
    tags: ['settlement', 'redis', 'lang:rust', 'repo:alpha-payments'],
    accessCount: 3,
  });
  const staleMem = makeMemory({
    id: 'a-stale',
    workspaceId: 'ws-alpha',
    title: 'Old settlement cron',
    body: 'Legacy settlement cron job.',
    state: 'quarantined',
  });
  const betaMem = makeMemory({
    id: 'b-wal',
    workspaceId: 'ws-beta',
    title: 'Beta settlement storefront copy',
    body: 'Display settlement notice on Beta checkout page.',
    tags: ['settlement', 'lang:typescript', 'repo:beta-storefront'],
  });

  const rehearsal = rehearseLocalRecall([alphaMem, staleMem, betaMem], {
    workspaceId: 'ws-alpha',
    prompt: 'How do we enforce settlement idempotency with redis?',
    viewer: 'alice',
    language: 'rust',
    repository: 'alpha-payments',
    tokenBudget: 400,
  });

  // Zero mutation to source records, project boundary enforced, stale item flagged.
  assert.equal(alphaMem.accessCount, 3);
  assert.equal(rehearsal.selected.length, 1);
  assert.equal(rehearsal.selected[0].memoryId, 'a-wal');
  assert.ok(rehearsal.skipped.some((h) => h.memoryId === 'a-stale' && h.stale));
  assert.ok(!rehearsal.selected.some((h) => h.workspaceId === 'ws-beta'));

  // OT-07.20: Search term explainability (matches production title/body retrieval & compound terms).
  const expl = explainRecallSearchTerms('settlement idempotency redis graphql', alphaMem);
  assert.ok(expl.matchedTerms.some((t) => t.term === 'settlement' && t.matchedIn.includes('title')));
  assert.ok(expl.matchedTerms.some((t) => t.term === 'redis' && t.matchedIn.includes('body')));
  assert.ok(expl.unmatchedTerms.includes('graphql'));
  assert.ok(expl.coverageRatio > 0.5);

  const compoundExpl = explainRecallSearchTerms(
    'checkout-timeout',
    makeMemory({ id: 't1', workspaceId: 'ws-alpha', title: 'Gateway', body: 'Use 8s timeout.' }),
  );
  assert.ok(compoundExpl.matchedTerms.some((t) => t.term === 'timeout' && t.matchedIn.includes('body')));

  // OT-07.19: Tag-only term 'refund' is NOT recalled by rehearsal (matches FTS/LIKE title/body).
  const tagOnlyMem = makeMemory({
    id: 'tag-only',
    workspaceId: 'ws-alpha',
    title: 'Ledger policy',
    body: 'Reconcile nightly batch totals.',
    tags: ['refund'],
  });
  const tagOnlyRehearsal = rehearseLocalRecall([tagOnlyMem], {
    workspaceId: 'ws-alpha',
    prompt: 'refund',
    viewer: 'alice',
  });
  assert.equal(tagOnlyRehearsal.selected.length, 0);
  assert.ok(tagOnlyRehearsal.skipped.some((s) => s.memoryId === 'tag-only'));
});

test('OT-07.13: retain three-word imperative duplicate rules with exact line numbers', () => {
  const report = detectDuplicateSkillRules([
    {
      name: 'skill-a',
      description: 'A',
      sourcePath: 'skills/skill-a/SKILL.md',
      body: '# A\n\n## Rules\n\n- Never publish automatically.\nSee docs.\n',
    },
    {
      name: 'skill-b',
      description: 'B',
      sourcePath: 'skills/skill-b/SKILL.md',
      body: '# B\n\nIntro\n\n## Safety\n\n- Never publish automatically.\nSee docs.\n',
    },
  ]);
  assert.equal(report.duplicates.length, 1);
  assert.equal(report.duplicates[0].normalizedRule, 'never publish automatically');
  assert.deepEqual(
    report.duplicates[0].occurrences.map((o) => [o.skillName, o.line]),
    [
      ['skill-a', 5],
      ['skill-b', 7],
    ],
  );
});

test('OT-07.21: expose ignored files in a context preview with gitignore negation and anchoring', () => {
  const files = [
    { path: 'src/config.ts', byteSize: 420 },
    { path: 'debug.log', byteSize: 2_000 },
    { path: 'keep.log', byteSize: 500 },
    { path: 'build/out.js', byteSize: 300 },
    { path: 'src/build/module.ts', byteSize: 300 },
    { path: 'generated/schema.ts', byteSize: 1_200 },
    { path: '.env.production', byteSize: 180 },
    { path: 'assets/logo.png', byteSize: 4_096, isBinary: true },
    { path: 'docs/huge-dump.json', byteSize: 900_000 },
    { path: 'links/external-secret', byteSize: 10, isSymlink: true },
  ];
  const ignored = collectIgnoredContextFiles('ws-alpha', files, {
    gitignoreRules: ['*.log', '!keep.log', '/build/'],
    ottoignoreRules: ['generated/'],
    maxBytes: 256 * 1024,
  });

  assert.ok(ignored.some((f) => f.path === 'debug.log' && f.reason === 'git_ignored'));
  assert.ok(!ignored.some((f) => f.path === 'keep.log'), 'negated !keep.log must be re-included');
  assert.ok(ignored.some((f) => f.path === 'build/out.js' && f.reason === 'git_ignored'));
  assert.ok(!ignored.some((f) => f.path === 'src/build/module.ts'), 'root-anchored /build/ must not match nested src/build');
  assert.ok(ignored.some((f) => f.path === 'generated/schema.ts' && f.reason === 'otto_ignored'));
  assert.ok(ignored.some((f) => f.path === '.env.production' && f.reason === 'secret_pattern'));
  assert.ok(ignored.some((f) => f.path === 'assets/logo.png' && f.reason === 'binary_file'));
  assert.ok(ignored.some((f) => f.path === 'docs/huge-dump.json' && f.reason === 'size_limit'));
  assert.ok(ignored.some((f) => f.path === 'links/external-secret' && f.reason === 'symlink'));
});

test('OT-07.22: keep chained decision history when merging equivalent notes and reject cross-project merge', () => {
  const storage = new MemoryStorage();
  const n1 = makeMemory({
    id: 'm1',
    workspaceId: 'ws-alpha',
    title: 'Retry backoff v1',
    body: 'Use 3 retries with exponential backoff.',
    createdAt: '2026-10-01T10:00:00Z',
    updatedAt: '2026-10-01T10:00:00Z',
  });
  const n2 = makeMemory({
    id: 'm2',
    workspaceId: 'ws-alpha',
    title: 'Retry backoff v2',
    body: 'Use 3 retries with jittered exponential backoff.',
    createdAt: '2026-11-01T10:00:00Z',
    updatedAt: '2026-11-01T10:00:00Z',
  });
  const betaNote = makeMemory({ id: 'b1', workspaceId: 'ws-beta', title: 'Beta retry' });

  // Cross-project merge must be rejected.
  assert.throws(() =>
    mergeEquivalentNotesWithHistory([n1, betaNote], {
      title: 'Invalid cross-project merge',
      body: 'Should fail',
      mergedBy: 'alice',
    }),
  );

  const firstMerge = mergeEquivalentNotesWithHistory([n1, n2], {
    title: 'Unified retry policy',
    body: 'Use 3 jittered exponential retries.',
    mergedBy: 'bob',
  });
  assert.equal(firstMerge.merged.decisionHistory?.length, 2);

  // Second-generation merge preserves chained history cleanly across refresh.
  const n3 = makeMemory({
    id: 'm3',
    workspaceId: 'ws-alpha',
    title: 'Retry backoff cap',
    body: 'Cap retry delay at 15s.',
    createdAt: '2026-12-01T10:00:00Z',
    updatedAt: '2026-12-01T10:00:00Z',
  });
  const secondMerge = mergeEquivalentNotesWithHistory([firstMerge.merged, n3], {
    title: 'Final retry policy',
    body: 'Use 3 jittered exponential retries capped at 15s.',
    mergedBy: 'carol',
  });
  saveProjectMemories(storage, 'ws-alpha', [secondMerge.merged]);
  const reloaded = loadProjectMemories(storage, 'ws-alpha');
  assert.equal(reloaded[0].decisionHistory?.length, 4);
  assert.equal(reloaded[0].decisionHistory?.[0].memoryId, 'm1');
});

test('OT-07.23: reviewer proposes and accepts a correction from a transcript while preserving history', () => {
  const storage = new MemoryStorage();
  const original = makeMemory({
    id: 'a-timeout',
    workspaceId: 'ws-alpha',
    title: 'Checkout timeout 30s',
    body: 'Use 30s timeout for checkout requests.',
  });
  const betaTarget = makeMemory({ id: 'b-timeout', workspaceId: 'ws-beta', title: 'Beta timeout' });

  // Reject cross-project transcript correction.
  assert.throws(() =>
    proposeTranscriptCorrection({
      workspaceId: 'ws-alpha',
      reviewerId: 'carol',
      targetMemory: betaTarget,
      proposedTitle: 'Wrong project',
      proposedBody: 'Should fail',
      rationale: 'Cross-project',
      transcriptRef: { sessionId: 's1', turnIndex: 2, speaker: 'alice', quote: 'quote' },
    }),
  );

  const proposal = proposeTranscriptCorrection({
    workspaceId: 'ws-alpha',
    reviewerId: 'carol',
    targetMemory: original,
    proposedTitle: 'Checkout timeout is 10s',
    proposedBody: 'Fail fast at 10s for checkout requests.',
    rationale: 'Postmortem confirmed 30s exhausted worker pool.',
    transcriptRef: {
      sessionId: 'sess-incident-9',
      turnIndex: 14,
      speaker: 'alice',
      quote: 'Standardize checkout timeout at 10s immediately.',
    },
  });
  assert.equal(proposal.state, 'suggested');
  assert.equal(proposal.transcriptCorrection?.status, 'pending');

  const { accepted, supersededTarget } = acceptTranscriptCorrection(proposal, 'dave', original);
  assert.equal(accepted.state, 'accepted');
  assert.equal(accepted.transcriptCorrection?.status, 'accepted');
  assert.equal(supersededTarget?.state, 'stale');
  assert.ok(accepted.decisionHistory?.some((h) => h.memoryId === 'a-timeout'));

  saveProjectMemories(storage, 'ws-alpha', [accepted, supersededTarget!]);
  const reloaded = loadProjectMemories(storage, 'ws-alpha');
  assert.equal(reloaded.find((m) => m.id === 'a-timeout')?.state, 'stale');
});

test('OT-07.24: estimate repeated cost of injecting a large file across turns and sessions', () => {
  const alphaCost = estimateRepeatedInjectionCost({
    workspaceId: 'ws-alpha',
    filePath: 'docs/architecture.md',
    byteSize: 80_000,
    turnsPerSession: 25,
    sessionsPerWeek: 20,
    inputPricePerMillionUsd: 3.0,
    cacheReadMultiplier: 0.1,
    cacheHitRate: 0.8,
  });
  const betaCost = estimateRepeatedInjectionCost({
    workspaceId: 'ws-beta',
    filePath: 'docs/architecture.md',
    byteSize: 1_200,
    turnsPerSession: 10,
    sessionsPerWeek: 5,
    inputPricePerMillionUsd: 3.0,
    cacheReadMultiplier: 0.1,
    cacheHitRate: 0.8,
  });

  assert.equal(alphaCost.tokensPerInjection, 20_000);
  assert.equal(alphaCost.severity, 'critical');
  assert.ok(alphaCost.uncachedWeeklyCostUsd > alphaCost.estimatedWeeklyCostUsd);
  assert.equal(betaCost.severity, 'low');
});

test('OT-07.25: detect context drift and cross-project violations between child and parent agents', () => {
  const parent: AgentContextFingerprint = {
    agentId: 'parent-alpha',
    workspaceId: 'ws-alpha',
    rootPath: '/repos/alpha',
    provider: 'claude',
    contextVersion: 4,
    bundleHash: contentFingerprint('alpha-v4'),
    soul: 'calm-staff',
    skills: ['release-ops', 'ci-hygiene'],
    decisionsHash: contentFingerprint('alpha-decisions-v4'),
    memoryIds: ['m1', 'm2'],
  };
  const staleChild: AgentContextFingerprint = {
    ...parent,
    agentId: 'child-stale',
    parentAgentId: 'parent-alpha',
    contextVersion: 2,
    decisionsHash: contentFingerprint('alpha-decisions-v2'),
    skills: ['release-ops'],
  };
  const wrongProjectChild: AgentContextFingerprint = {
    ...parent,
    agentId: 'child-wrong-ws',
    parentAgentId: 'parent-alpha',
    workspaceId: 'ws-beta',
    rootPath: '/repos/beta',
  };

  const drift = detectParentChildContextDrift(parent, staleChild);
  assert.equal(drift.drifted, true);
  assert.equal(drift.crossWorkspaceMismatch, false);
  assert.equal(drift.versionLag, 2);
  assert.equal(drift.severity, 'major');

  const violation = detectParentChildContextDrift(parent, wrongProjectChild);
  assert.equal(violation.crossWorkspaceMismatch, true);
  assert.equal(violation.severity, 'cross_project_violation');
});
