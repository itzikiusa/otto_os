// Pass 4 Major verification tests:
// - OT-16.03: Large-repo (100,000-file) warm symbol index, lock-free snapshot reads
//             during active background updates, dirty-overlay masking, safe cache hydration.
// - OT-16.26: Remote SSH unsaved-draft journaling, disconnect preservation, host-key
//             identity verification (hard-block on mismatch/unverified), 3-way comparison,
//             zero-overwrite merge/adopt-with-backup resolution, and save-write blocking.

import assert from 'node:assert/strict';
import { test } from 'node:test';
import { componentFunctions } from './componentFunctions.ts';
import { deferred, loadSource } from './sourceHarness.ts';
import {
  buildQuickOpenSearchKey,
  computeQuickOpenFreshness,
  parseQuickOpenQuery,
} from '../src/modules/ide/search/ideQuickOpenModel.ts';
import {
  DEFAULT_PERSIST_MAX_BYTES,
  IdeWarmSymbolIndex,
  WARM_INDEX_STORAGE_PREFIX,
  type WarmIndexedFile,
  type WarmIndexedSymbol,
} from '../src/modules/ide/shell/ideWarmSymbolIndex.ts';
import {
  RemoteHostIdentityError,
  buildRemoteRecoveryPlan,
  isSshDisconnectError,
  listRemoteDraftsForConnection,
  markRemoteConnectionDisconnected,
  normalizeHostKeyFingerprint,
  pinHostFingerprint,
  readPinnedHostFingerprints,
  readRemoteBackups,
  recordRemoteDraftSnapshot,
  remoteDraftKey,
  resolveRemoteRecoveryPlan,
  verifyHostKeyIdentity,
  type StorageLike,
} from '../src/modules/ide/store/ideRemoteRecovery.ts';

function createMemoryStorage(maxChars = 5_000_000): StorageLike & { store: Map<string, string>; totalChars: () => number } {
  const store = new Map<string, string>();
  const totalChars = () => {
    let total = 0;
    for (const [k, v] of store) total += k.length + v.length;
    return total;
  };
  return {
    store,
    totalChars,
    getItem: (k: string) => store.get(k) ?? null,
    setItem: (k: string, v: string) => {
      const existing = store.get(k);
      const nextTotal = totalChars() - (existing !== undefined ? k.length + existing.length : 0) + k.length + v.length;
      if (nextTotal > maxChars) {
        const err = new Error(`QuotaExceededError: ${nextTotal} > ${maxChars}`);
        err.name = 'QuotaExceededError';
        throw err;
      }
      store.set(k, v);
    },
    removeItem: (k: string) => {
      store.delete(k);
    },
  };
}

// ============================================================================
// OT-16.03 — Maintain usable navigation during large repository indexing
// ============================================================================

test('OT-16.03: 100,000-file warm index reaches a known symbol well under 3s while background updates continue', async () => {
  const FILE_COUNT = 100_000;
  const TARGET_INDEX = 73_421;
  const TARGET_PATH = `/monorepo/services/payments/pkg/ledger_${String(TARGET_INDEX).padStart(6, '0')}.ts`;
  const TARGET_SYMBOL = 'reconcilePaymentLedger';

  const files: WarmIndexedFile[] = new Array(FILE_COUNT);
  const symbols: WarmIndexedSymbol[] = new Array(FILE_COUNT);
  for (let i = 0; i < FILE_COUNT; i++) {
    const dir = i % 200;
    const path =
      i === TARGET_INDEX
        ? TARGET_PATH
        : `/monorepo/pkg_${dir}/mod_${Math.floor(i / 200)}/file_${String(i).padStart(6, '0')}.ts`;
    files[i] = { path, rev: 1 };
    symbols[i] =
      i === TARGET_INDEX
        ? {
            name: TARGET_SYMBOL,
            path: TARGET_PATH,
            line: 42,
            column: 17,
            kind: 'function',
            container: 'LedgerService',
            preview: 'export function reconcilePaymentLedger(batchId: string)',
          }
        : {
            name: `handleServiceOp_${i}`,
            path,
            line: (i % 90) + 1,
            column: 1,
            kind: 'function',
          };
  }

  const index = new IdeWarmSymbolIndex('local::/monorepo', { chunkSize: 1000, sliceBudgetMs: 4 });
  const buildStart = performance.now();
  index.loadWarmSnapshot('local::/monorepo', files, symbols);
  const buildElapsedMs = performance.now() - buildStart;

  // Verify persistent warm cache round-trip on the full 100k fixture using PRODUCTION DEFAULTS
  // (no cap overrides!) and a realistic 5 MB browser Web Storage quota adapter.
  const cacheStorage = createMemoryStorage(5_000_000);
  assert.equal(index.persistToStorage(cacheStorage), true, 'default persistToStorage must succeed within realistic 5 MB storage quota');
  const storedRaw = cacheStorage.getItem(`${WARM_INDEX_STORAGE_PREFIX}local::/monorepo`) ?? '';
  assert.ok(storedRaw.length > 0 && storedRaw.length <= DEFAULT_PERSIST_MAX_BYTES, `serialized warm cache must respect default byte budget, got ${storedRaw.length} chars`);
  const warmIndex = new IdeWarmSymbolIndex('local::/monorepo', { chunkSize: 800, sliceBudgetMs: 4 });
  const hydrateStart = performance.now();
  assert.equal(warmIndex.hydrateFromStorage(cacheStorage, 'local::/monorepo'), true);
  const hydrateElapsedMs = performance.now() - hydrateStart;
  assert.equal(warmIndex.getStatus().hydratedFromCache, true);
  assert.equal(warmIndex.getStatus().indexedFiles, FILE_COUNT);
  assert.equal(warmIndex.getStatus().indexedSymbols, FILE_COUNT);

  // Start continuous background delta updates (8,000 incremental updates across multiple time slices).
  const bgFiles: WarmIndexedFile[] = [];
  const bgSymbols: Array<{ path: string; symbols: WarmIndexedSymbol[] }> = [];
  for (let i = 0; i < 4000; i++) {
    const p = `/monorepo/live_updates/batch_${i}.ts`;
    bgFiles.push({ path: p, rev: 2 });
    bgSymbols.push({
      path: p,
      symbols: [{ name: `streamDeltaHandler_${i}`, path: p, line: 10, kind: 'function' }],
    });
  }
  warmIndex.enqueueUpdates({ upsertFiles: bgFiles, upsertSymbolsByFile: bgSymbols });

  // Background updates MUST be actively in progress during navigation!
  const midStatus = warmIndex.getStatus();
  assert.equal(midStatus.indexingInProgress, true, 'background updates must be active during lookup');
  assert.ok(midStatus.pendingUpdates > 0, 'pending update queue must still be draining');

  // Reach the known symbol by exact name, substring, and prefix while updates continue.
  const exactRes = warmIndex.search(TARGET_SYMBOL, { mode: 'symbols', limit: 20 });
  const subRes = warmIndex.search('PaymentLedger', { mode: 'symbols', limit: 20 });
  const fileRes = warmIndex.search('ledger_073421', { mode: 'files', limit: 20 });

  assert.equal(exactRes.indexingInProgress, true);
  assert.equal(exactRes.fromWarmIndex, true);
  assert.equal(exactRes.items[0]?.path, TARGET_PATH);
  assert.equal(exactRes.items[0]?.line, 42);
  assert.equal(exactRes.items[0]?.symbol_kind, 'function');
  assert.ok(
    exactRes.elapsedMs < 3000,
    `expected warm exact symbol lookup < 3000ms, got ${exactRes.elapsedMs.toFixed(2)}ms`,
  );

  assert.equal(subRes.items[0]?.path, TARGET_PATH);
  assert.ok(
    subRes.elapsedMs < 3000,
    `expected warm substring symbol lookup < 3000ms, got ${subRes.elapsedMs.toFixed(2)}ms`,
  );

  assert.equal(fileRes.items[0]?.path, TARGET_PATH);
  assert.ok(
    fileRes.elapsedMs < 3000,
    `expected warm file lookup < 3000ms, got ${fileRes.elapsedMs.toFixed(2)}ms`,
  );

  // Record exact benchmark telemetry in stdout for evidence log.
  console.log(
    `[OT-16.03 benchmark] files=${FILE_COUNT} cacheBytes=${storedRaw.length} build=${buildElapsedMs.toFixed(1)}ms hydrate=${hydrateElapsedMs.toFixed(1)}ms exactLookup=${exactRes.elapsedMs.toFixed(2)}ms substringLookup=${subRes.elapsedMs.toFixed(2)}ms fileLookup=${fileRes.elapsedMs.toFixed(2)}ms (budget=3000ms)`,
  );

  // Also exercise tight-quota (512 KB) QuotaExceededError step-down: hot target at index 73,421 still survives reopen!
  const tightStorage = createMemoryStorage(512_000);
  index.touchPath(TARGET_PATH);
  assert.equal(index.persistToStorage(tightStorage), true, 'must step down gracefully under tight 512 KB quota');
  const tightRaw = tightStorage.getItem(`${WARM_INDEX_STORAGE_PREFIX}local::/monorepo`) ?? '';
  assert.ok(tightRaw.length <= 512_000);
  const tightReopen = new IdeWarmSymbolIndex('local::/monorepo', { chunkSize: 800, sliceBudgetMs: 4 });
  assert.equal(tightReopen.hydrateFromStorage(tightStorage, 'local::/monorepo'), true);
  const tightHit = tightReopen.search(TARGET_SYMBOL, { mode: 'symbols', limit: 10 });
  assert.equal(tightHit.items[0]?.path, TARGET_PATH, 'hot target past index 6,000 must survive tight-quota reopen');

  // Ensure background updates cleanly drain and commit the next immutable generation.
  await warmIndex.whenIdle();
  const finalStatus = warmIndex.getStatus();
  assert.equal(finalStatus.indexingInProgress, false);
  assert.equal(finalStatus.generation, 2);
  assert.equal(finalStatus.indexedFiles, FILE_COUNT + 4000);
  const afterUpdateHit = warmIndex.search('streamDeltaHandler_3999', { mode: 'symbols' });
  assert.equal(afterUpdateHit.items[0]?.path, '/monorepo/live_updates/batch_3999.ts');
});

test('OT-16.03: real ideWarmIndexState + runSearch serves warm hit on reopen under default persistence while server search is still pending', async () => {
  const sharedStorage = createMemoryStorage(5_000_000);
  const rootKey = 'local::/monorepo';
  const targetPath = '/monorepo/services/payments/pkg/ledger_073421.ts';

  // Seed default-cap persisted cache as a prior IDE session would.
  const prior = new IdeWarmSymbolIndex(rootKey);
  const files: WarmIndexedFile[] = Array.from({ length: 12_000 }, (_, i) => ({
    path: i === 9_421 ? targetPath : `/monorepo/pkg_${i % 100}/mod_${Math.floor(i / 100)}/file_${i}.ts`,
    rev: 1,
  }));
  const symbols: WarmIndexedSymbol[] = files.map((f, i) => (
    i === 9_421
      ? { name: 'reconcilePaymentLedger', path: targetPath, line: 42, column: 17, kind: 'function', container: 'LedgerService' }
      : { name: `op_${i}`, path: f.path, line: 1, column: 1, kind: 'function' }
  ));
  prior.loadWarmSnapshot(rootKey, files, symbols);
  assert.equal(prior.persistToStorage(sharedStorage), true);

  // Reopen fresh reactive ideWarmIndexState bridge and runSearch with a slow pending /ide/search call!
  const warmStateMod = loadSource(
    new URL('../src/modules/ide/shell/ideWarmIndexState.svelte.ts', import.meta.url),
    { '../../../lib/components/cm-ide-drafts': { ideWebStorage: () => sharedStorage } },
    {},
    { relative: true },
  );
  // Start active background updates on the reopened bridge before searching.
  warmStateMod.ideWarmIndex.useRoot(rootKey);
  warmStateMod.ideWarmIndex.enqueueDelta(rootKey, {
    upsertFiles: Array.from({ length: 1500 }, (_, i) => ({ path: `/monorepo/live/u_${i}.ts`, rev: 2 })),
  });
  assert.equal(warmStateMod.ideWarmIndex.status.indexingInProgress, true);

  const slowServerSearch = deferred<{ items: unknown[]; truncated: boolean }>();
  const helpersMod = loadSource(
    new URL('../src/modules/ide/shell/ideLspAndSearchHelpers.ts', import.meta.url),
    {
      '../../../lib/api/client': {
        api: { long: { post: () => slowServerSearch.promise } },
      },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      '../../../lib/toast.svelte': { toasts: { info: () => {}, error: () => {} } },
      '../../../lib/toastError': { toastError: () => {} },
      './ideWarmIndexState.svelte': warmStateMod,
    },
    {},
    { relative: true },
  );

  const searchHost = {
    target: { kind: 'local', root: '/monorepo', connection_id: null },
    targetPayload: { kind: 'local', root: '/monorepo' },
    searchError: null as string | null,
    searchResults: [] as Array<{ path: string; line?: number; symbol?: string }>,
    searchTruncated: false,
    searchLoading: false,
    searchScopePath: null as string | null,
  };

  const t0 = performance.now();
  const pendingSearch = helpersMod.runSearchWorkspace(searchHost, 'reconcilePaymentLedger', 'symbols');
  await new Promise((r) => setTimeout(r, 10));
  const warmNavMs = performance.now() - t0;

  // Before the slow cold server search even resolves, warm navigation ALREADY populated the target!
  assert.equal(searchHost.searchResults[0]?.path, targetPath);
  assert.equal(searchHost.searchResults[0]?.line, 42);
  assert.ok(warmNavMs < 3000, `warm navigation via runSearchWorkspace took ${warmNavMs.toFixed(1)}ms`);

  slowServerSearch.resolve({ items: searchHost.searchResults, truncated: false });
  await pendingSearch;
  assert.equal(searchHost.searchLoading, false);
});

test('OT-16.03: dirty overlay masks deleted and updated files immediately without stale-corrupted results', async () => {
  const index = new IdeWarmSymbolIndex('local::/app', { chunkSize: 100 });
  index.loadWarmSnapshot(
    'local::/app',
    [
      { path: '/app/src/old.ts', rev: 1 },
      { path: '/app/src/edit.ts', rev: 1 },
    ],
    [
      { name: 'obsoleteBillingJob', path: '/app/src/old.ts', line: 5, kind: 'function' },
      { name: 'legacyComputeFee', path: '/app/src/edit.ts', line: 12, kind: 'function' },
    ],
  );

  // Apply live delete + symbol replacement while background reconciliation is pending.
  index.applyLiveDelta({
    removeFiles: ['/app/src/old.ts'],
    upsertSymbolsByFile: [
      {
        path: '/app/src/edit.ts',
        symbols: [{ name: 'modernComputeFee', path: '/app/src/edit.ts', line: 18, kind: 'function' }],
      },
    ],
  });

  // Immediately before the background snapshot swap completes, stale hits must NEVER leak.
  assert.equal(index.search('obsoleteBillingJob', { mode: 'symbols' }).items.length, 0);
  assert.equal(index.search('old.ts', { mode: 'files' }).items.length, 0);
  assert.equal(index.search('legacyComputeFee', { mode: 'symbols' }).items.length, 0);
  const fresh = index.search('modernComputeFee', { mode: 'symbols' });
  assert.equal(fresh.items.length, 1);
  assert.equal(fresh.items[0].line, 18);

  await index.whenIdle();
  assert.equal(index.search('obsoleteBillingJob', { mode: 'symbols' }).items.length, 0);
  assert.equal(index.search('legacyComputeFee', { mode: 'symbols' }).items.length, 0);
  assert.equal(index.search('modernComputeFee', { mode: 'symbols' }).items.length, 1);
});

test('OT-16.03: hydrateFromCacheJson safely rejects malformed JSON, wrong version, and mismatched rootKey', () => {
  const storage = createMemoryStorage();
  const idx = new IdeWarmSymbolIndex('local::/repo-a');

  assert.equal(idx.hydrateFromCacheJson('{not valid json', 'local::/repo-a'), false);
  assert.equal(idx.hydrateFromCacheJson(JSON.stringify({ v: 99, rootKey: 'local::/repo-a', files: [], symbols: [] })), false);
  assert.equal(
    idx.hydrateFromCacheJson(
      JSON.stringify({ v: 1, rootKey: 'local::/repo-b', savedAt: 1, files: [['/repo-b/a.ts', 1]], symbols: [] }),
      'local::/repo-a',
    ),
    false,
  );

  storage.setItem(`${WARM_INDEX_STORAGE_PREFIX}local::/repo-a`, '{corrupt');
  assert.equal(idx.hydrateFromStorage(storage, 'local::/repo-a'), false);
  assert.equal(idx.getStatus().indexedFiles, 0);
});

// ============================================================================
// OT-16.26 — Recover unsaved remote IDE work across SSH disconnects
// ============================================================================

test('OT-16.26: journals unsaved SSH drafts locally, skips secret paths, and preserves drafts across disconnect', () => {
  const storage = createMemoryStorage();
  const fp = 'SHA256:AbCdEfGhIjKlMnOpQrStUvWxYz0123456789ABCDEFG';

  const saved = recordRemoteDraftSnapshot(
    {
      connectionId: 'ssh-prod-1',
      connectionName: 'prod-eu-1',
      hostEndpoint: 'deploy@prod-eu-1.internal:22',
      hostKeyFingerprint: fp,
      remotePath: '/srv/app/config/router.ts',
      baseText: 'export const timeout = 30;\nexport const retries = 2;\n',
      baseSha256: 'sha-base-1',
      unsavedLocalText: 'export const timeout = 60;\nexport const retries = 2;\n',
      savedAt: 1000,
    },
    storage,
  );
  assert.ok(saved);
  assert.equal(
    saved.key,
    remoteDraftKey('ssh-prod-1', fp, '/srv/app/config/router.ts'),
  );
  assert.equal(saved.status, 'editing');

  // Secret files must NEVER be persisted into local Web Storage.
  assert.equal(
    recordRemoteDraftSnapshot(
      {
        connectionId: 'ssh-prod-1',
        hostKeyFingerprint: fp,
        remotePath: '/srv/app/.env',
        baseText: 'SECRET=old',
        baseSha256: 'sha-sec',
        unsavedLocalText: 'SECRET=new',
      },
      storage,
    ),
    null,
  );
  assert.equal(
    recordRemoteDraftSnapshot(
      {
        connectionId: 'ssh-prod-1',
        hostKeyFingerprint: fp,
        remotePath: '/home/deploy/.ssh/id_ed25519',
        baseText: 'a',
        baseSha256: 'b',
        unsavedLocalText: 'c',
      },
      storage,
    ),
    null,
  );

  // Drop SSH during editing -> preserve dirty edits with awaiting_reconnect status.
  assert.equal(isSshDisconnectError(new Error('SSH connection reset by peer'), 502), true);
  assert.equal(isSshDisconnectError(new Error('Conflict'), 409), false);

  const preserved = markRemoteConnectionDisconnected('ssh-prod-1', 2500, storage);
  assert.equal(preserved.length, 1);
  assert.equal(preserved[0].status, 'awaiting_reconnect');
  assert.equal(preserved[0].disconnectedAt, 2500);
  assert.equal(preserved[0].unsavedLocalText, 'export const timeout = 60;\nexport const retries = 2;\n');

  // Re-reading from storage returns the exact preserved draft.
  const reloaded = listRemoteDraftsForConnection('ssh-prod-1', storage);
  assert.equal(reloaded.length, 1);
  assert.equal(reloaded[0].baseSha256, 'sha-base-1');
  assert.equal(reloaded[0].hostKeyFingerprint, normalizeHostKeyFingerprint(fp));
});

test('OT-16.26: host identity mismatch or missing fingerprint HARD-BLOCKS all remote writes/merges', () => {
  const storage = createMemoryStorage();
  const pinnedFp = 'SHA256:ValidExpectedHostKeyFingerprint1234567890A';
  const spoofedFp = 'SHA256:DIFFERENT_SPOOFED_HOST_KEY_FINGERPRINT_999';

  const draft = recordRemoteDraftSnapshot(
    {
      connectionId: 'ssh-prod-1',
      connectionName: 'prod-eu-1',
      hostKeyFingerprint: pinnedFp,
      remotePath: '/srv/app/server.ts',
      baseText: 'const port = 8080;\n',
      baseSha256: 'sha-base',
      unsavedLocalText: 'const port = 9090;\n',
    },
    storage,
  )!;
  markRemoteConnectionDisconnected('ssh-prod-1', 5000, storage);

  // 1. Mismatched fingerprint on reconnect
  const mismatchPlan = buildRemoteRecoveryPlan(draft, {
    observedHostKeyFingerprint: spoofedFp,
    remoteContent: 'const port = 8081;\n',
    remoteSha256: 'sha-remote-2',
  });
  assert.equal(mismatchPlan.hostVerification.ok, false);
  assert.equal(mismatchPlan.hostVerification.status, 'mismatch');
  assert.equal(mismatchPlan.hostVerification.blocked, true);
  assert.equal(mismatchPlan.verdict, 'host_mismatch_blocked');
  assert.equal(mismatchPlan.canWriteRemote, false);
  assert.equal(mismatchPlan.canMergeClean, false);
  assert.equal(mismatchPlan.canAdoptRemote, false);

  assert.throws(
    () => resolveRemoteRecoveryPlan(mismatchPlan, 'merge_clean', { storage }),
    RemoteHostIdentityError,
  );
  assert.throws(
    () => resolveRemoteRecoveryPlan(mismatchPlan, 'keep_resolved', { resolvedText: 'const port = 9090;\n', storage }),
    RemoteHostIdentityError,
  );
  assert.throws(
    () => resolveRemoteRecoveryPlan(mismatchPlan, 'adopt_remote_with_backup', { storage }),
    RemoteHostIdentityError,
  );

  // Cancel is always safe and keeps the local draft untouched.
  const canceled = resolveRemoteRecoveryPlan(mismatchPlan, 'cancel_keep_local', { storage });
  assert.equal(canceled.remoteWritten, false);
  assert.equal(canceled.dirty, true);
  assert.equal(canceled.editorContent, 'const port = 9090;\n');

  // 2. Unverified / missing fingerprint on reconnect
  const unverifiedPlan = buildRemoteRecoveryPlan(draft, {
    observedHostKeyFingerprint: '',
    remoteContent: 'const port = 8080;\n',
    remoteSha256: 'sha-base',
  });
  assert.equal(unverifiedPlan.hostVerification.ok, false);
  assert.equal(unverifiedPlan.hostVerification.status, 'unverified');
  assert.equal(unverifiedPlan.hostVerification.blocked, true);
  assert.equal(unverifiedPlan.verdict, 'host_unverified_blocked');
  assert.equal(unverifiedPlan.canWriteRemote, false);

  // 3. Pinned host fingerprint persistence round-trip
  assert.equal(pinHostFingerprint('ssh-prod-1', pinnedFp, storage), pinnedFp);
  assert.equal(readPinnedHostFingerprints(storage)['ssh-prod-1'], pinnedFp);
  assert.equal(verifyHostKeyIdentity(pinnedFp, pinnedFp).ok, true);
});

test('OT-16.26: verified reconnect with non-overlapping remote change offers clean 3-way merge without auto-overwriting remote', () => {
  const storage = createMemoryStorage();
  const fp = 'SHA256:VerifiedProductionServerKeyFingerprint12345';
  const base = 'const host = "0.0.0.0";\nconst port = 8080;\nconst workers = 4;\nconst logLevel = "info";\n';
  const unsavedLocal = 'const host = "0.0.0.0";\nconst port = 9000;\nconst workers = 4;\nconst logLevel = "info";\n';
  const remoteChanged = 'const host = "0.0.0.0";\nconst port = 8080;\nconst workers = 4;\nconst logLevel = "debug";\n';

  const draft = recordRemoteDraftSnapshot(
    {
      connectionId: 'ssh-prod-2',
      connectionName: 'prod-us-2',
      hostKeyFingerprint: fp,
      remotePath: '/srv/app/env.ts',
      baseText: base,
      baseSha256: 'sha-base-v1',
      unsavedLocalText: unsavedLocal,
    },
    storage,
  )!;
  markRemoteConnectionDisconnected('ssh-prod-2', 6000, storage);

  const plan = buildRemoteRecoveryPlan(draft, {
    observedHostKeyFingerprint: fp,
    remoteContent: remoteChanged,
    remoteSha256: 'sha-remote-v2',
  });

  assert.equal(plan.hostVerification.ok, true);
  assert.equal(plan.hostVerification.status, 'verified');
  assert.equal(plan.remoteChangedSinceBase, true);
  assert.equal(plan.verdict, 'clean_merge');
  assert.equal(plan.merge.kind, 'clean');
  assert.equal(plan.canWriteRemote, true);
  assert.equal(plan.canMergeClean, true);
  assert.equal(plan.diffBaseVsLocal.changed, true);
  assert.equal(plan.diffBaseVsRemote.changed, true);
  assert.equal(plan.diffLocalVsRemote.changed, true);

  const resolved = resolveRemoteRecoveryPlan(plan, 'merge_clean', { storage, now: 7000 });
  assert.equal(
    resolved.editorContent,
    'const host = "0.0.0.0";\nconst port = 9000;\nconst workers = 4;\nconst logLevel = "debug";\n',
  );
  assert.equal(resolved.nextSavedContent, remoteChanged);
  assert.equal(resolved.nextSha256, 'sha-remote-v2');
  assert.equal(resolved.dirty, true, 'merged buffer stays dirty until user explicitly saves');
  assert.equal(resolved.remoteWritten, false, 'NEVER automatically overwrites remote file');
});

test('OT-16.26: verified reconnect with overlapping conflict exposes base lines, allows resolved buffer or remote adoption with local backup', () => {
  const storage = createMemoryStorage();
  const fp = 'SHA256:VerifiedStagingServerKeyFingerprint98765432';
  const base = 'export const rateLimit = 100;\nexport const burst = 20;\n';
  const unsavedLocal = 'export const rateLimit = 250;\nexport const burst = 20;\n';
  const remoteChanged = 'export const rateLimit = 500;\nexport const burst = 20;\n';

  const draft = recordRemoteDraftSnapshot(
    {
      connectionId: 'ssh-stg-1',
      connectionName: 'staging-1',
      hostKeyFingerprint: fp,
      remotePath: '/srv/app/limits.ts',
      baseText: base,
      baseSha256: 'sha-base-lim',
      unsavedLocalText: unsavedLocal,
    },
    storage,
  )!;

  const plan = buildRemoteRecoveryPlan(draft, {
    observedHostKeyFingerprint: fp,
    remoteContent: remoteChanged,
    remoteSha256: 'sha-remote-lim',
  });

  assert.equal(plan.hostVerification.ok, true);
  assert.equal(plan.verdict, 'conflict');
  assert.equal(plan.merge.kind, 'conflict');
  assert.equal(plan.canMergeClean, false);
  assert.equal(plan.merge.conflicts.length, 1);
  assert.deepEqual(plan.merge.conflicts[0].baseLines, ['export const rateLimit = 100;']);
  assert.deepEqual(plan.merge.conflicts[0].mineLines, ['export const rateLimit = 250;']);
  assert.deepEqual(plan.merge.conflicts[0].theirsLines, ['export const rateLimit = 500;']);

  // Auto-merge must refuse overlapping conflicts.
  assert.throws(() => resolveRemoteRecoveryPlan(plan, 'merge_clean', { storage }));

  // Option A: Keep manually resolved buffer (still zero auto-overwrite of remote!).
  const manual = resolveRemoteRecoveryPlan(plan, 'keep_resolved', {
    resolvedText: 'export const rateLimit = 375;\nexport const burst = 20;\n',
    storage,
    now: 8000,
  });
  assert.equal(manual.editorContent, 'export const rateLimit = 375;\nexport const burst = 20;\n');
  assert.equal(manual.nextSha256, 'sha-remote-lim');
  assert.equal(manual.dirty, true);
  assert.equal(manual.remoteWritten, false);

  // Option B: Adopt remote version AND preserve a local backup copy of unsaved local edits!
  const adopted = resolveRemoteRecoveryPlan(plan, 'adopt_remote_with_backup', { storage, now: 9000 });
  assert.equal(adopted.editorContent, remoteChanged);
  assert.equal(adopted.nextSavedContent, remoteChanged);
  assert.equal(adopted.dirty, false);
  assert.equal(adopted.remoteWritten, false);
  assert.ok(adopted.backup);
  assert.equal(adopted.backup.localDraftText, unsavedLocal);
  assert.equal(adopted.backup.baseText, base);

  const storedBackups = readRemoteBackups(storage);
  assert.equal(storedBackups.length, 1);
  assert.equal(storedBackups[0].localDraftText, unsavedLocal);
  assert.equal(storedBackups[0].remotePath, '/srv/app/limits.ts');
});

test('OT-16.26: saveEditorFile hard-blocks remote PUT when SSH host identity verification failed on reconnect', async () => {
  const storage = createMemoryStorage();
  const toastsErr: string[] = [];
  const toastsInfo: string[] = [];
  let putCalls = 0;

  const recStateMod = loadSource(
    new URL('../src/modules/ide/store/ideRemoteRecoveryState.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': { api: { get: async () => { throw new Error('unused'); } } },
      '../../../lib/components/cm-ide-drafts': { ideWebStorage: () => storage },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      '../../../lib/toast.svelte': {
        toasts: {
          error: (t: string) => toastsErr.push(t),
          info: (t: string) => toastsInfo.push(t),
        },
      },
    },
    {},
    { relative: true },
  );
  const controller = recStateMod.ideRemoteRecovery;

  const pinnedFp = 'SHA256:TrustedHostKeyFingerprintBeforeDisconnect123';
  const spoofedFp = 'SHA256:UntrustedSpoofedHostKeyFingerprintAfterDrop9';
  controller.registerHostFingerprint('ssh-1', pinnedFp, 'deploy@prod:22');

  const sshTab = {
    path: '/srv/app/main.ts',
    name: 'main.ts',
    content: 'const mode = "local-unsaved";\n',
    savedContent: 'const mode = "base";\n',
    dirty: true,
    eol: '\n' as const,
    sha256: 'sha-base',
    language: 'typescript',
    readOnly: false,
    truncated: false,
    loading: false,
    error: null,
    preview: false,
  };
  const ideHost = {
    target: { kind: 'ssh' as const, root: '/srv/app', connection_id: 'ssh-1', connection_name: 'prod' },
    tabs: [sshTab],
    activePath: sshTab.path,
    formatOnSave: false,
    resolvePath: (p: string) => p,
    getBuffer: () => sshTab.content,
    targetQuery: () => 'kind=ssh&connection_id=ssh-1',
    replaceBufferContent: (_p: string, next: string) => {
      sshTab.content = next;
      return true;
    },
    updateBuffer: (_p: string, next: string) => {
      sshTab.content = next;
    },
    applyQuickFixEdits: async () => true,
    formatActiveFile: async () => {},
    syncWorkspacePort: () => {},
  };

  // Journal edit, drop SSH, then reconnect with a mismatched host fingerprint.
  const awaiting = controller.noteSshDisconnect(ideHost, new Error('SSH connection reset'));
  assert.equal(awaiting.length, 1);
  assert.equal(controller.isConnectionDisconnected('ssh-1'), true);

  const plans = await controller.reconcileOnReconnect(ideHost, spoofedFp, async () => ({
    content: 'const mode = "remote-changed";\n',
    sha256: 'sha-remote',
  }));
  assert.equal(plans.length, 1);
  assert.equal(plans[0].hostVerification.status, 'mismatch');
  assert.equal(controller.modalOpen, true);

  // Verify the write-block guard is active and blocks saveEditorFile from issuing PUT.
  const guard = controller.isRemoteWriteBlocked('ssh-1', sshTab.path);
  assert.equal(guard.blocked, true);

  const prepMod = loadSource(
    new URL('../src/modules/ide/editor/ideSavePrep.ts', import.meta.url),
    {
      '../../../lib/idePreferences.svelte': { idePreferences: { current: { eslintFixOnSave: false } } },
      '../store/ideBufferPerf': {
        performSaveFile: async () => {
          putCalls += 1;
          return true;
        },
      },
      '../store/ideLazyModules': { loadLspMod: async () => ({}) },
      '../store/ideRemoteRecoveryState.svelte': recStateMod,
      '../../../lib/toast.svelte': {
        toasts: { error: (t: string) => toastsErr.push(t), info: () => {} },
      },
    },
  );

  const saved = await prepMod.saveEditorFile(ideHost, { getBuffer: () => sshTab.content }, sshTab.path, false, {});
  assert.equal(saved, false, 'remote save must be hard-blocked when host fingerprint mismatched');
  assert.equal(putCalls, 0, 'no PUT request may be sent to an unverified/mismatched SSH host');
});

test('OT-16.26: actual reconnect caller (connectAndReconcileSshTarget) never seeds observed key from config — blocks config A + handshake B and missing identity', async () => {
  const storage = createMemoryStorage();
  const cache = new Map();
  const imports = {
    '../../../lib/api/client': { api: {} },
    '../../../lib/components/cm-ide-drafts': { ideWebStorage: () => storage },
    '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
    '../../../lib/toast.svelte': { toasts: { info: () => {}, error: () => {} } },
  };
  const recStateMod = loadSource(
    new URL('../src/modules/ide/store/ideRemoteRecoveryState.svelte.ts', import.meta.url),
    imports,
    {},
    { relative: true },
    cache,
  );
  const reconnectMod = loadSource(
    new URL('../src/modules/ide/store/ideSshReconnect.ts', import.meta.url),
    imports,
    {},
    { relative: true },
    cache,
  );
  const controller = recStateMod.ideRemoteRecovery;

  const fpA = 'SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';
  const fpB = 'SHA256:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB';

  const makeHost = (connId: string, connName: string) => {
    const tab = {
      path: '/repo/main.ts',
      name: 'main.ts',
      content: 'const x = "unsaved-local";\n',
      savedContent: 'const x = "base";\n',
      dirty: true,
      eol: '\n' as const,
      sha256: 'sha-base',
      language: 'typescript',
      readOnly: false,
      truncated: false,
      loading: false,
      error: null,
      preview: false,
    };
    return {
      target: { kind: 'ssh' as const, root: '/repo', connection_id: connId, connection_name: connName },
      tabs: [tab],
      getBuffer: () => tab.content,
      targetQuery: () => `kind=ssh&connection_id=${connId}`,
      replaceBufferContent: (_p: string, next: string) => { tab.content = next; return true; },
      updateBuffer: (_p: string, next: string) => { tab.content = next; },
      setSshTarget: async (id: string, root: string, name?: string | null) => {
        hostTarget.target = { kind: 'ssh', root, connection_id: id, connection_name: name ?? id };
        return true;
      },
    };
  };

  // 1. Config A with handshake B -> MUST detect mismatch and HARD-BLOCK (never seed observed from config!).
  const hostTarget = makeHost('conn-cfg-a', 'prod-a');
  controller.registerHostFingerprint('conn-cfg-a', fpA, 'deploy@prod-a:22');
  controller.noteSshDisconnect(hostTarget, new Error('connection reset'));
  assert.equal(controller.isConnectionDisconnected('conn-cfg-a'), true);

  const mismatchOutcome = await reconnectMod.connectAndReconcileSshTarget({
    ide: hostTarget,
    recovery: controller,
    conn: { id: 'conn-cfg-a', name: 'prod-a', params: { host_key_fingerprint: fpA } },
    root: '/repo',
    endpoint: 'deploy@prod-a:22',
    probeHostKey: async () => ({ authenticated: true, observedFingerprint: fpB }),
    fetchRemoteFile: async () => ({ content: 'const x = "remote";\n', sha256: 'sha-remote' }),
  });
  assert.equal(mismatchOutcome.connected, true);
  assert.equal(mismatchOutcome.observedFingerprint, fpB);
  assert.equal(mismatchOutcome.plans.length, 1);
  assert.equal(mismatchOutcome.plans[0].hostVerification.status, 'mismatch');
  assert.equal(mismatchOutcome.plans[0].hostVerification.blocked, true);
  assert.equal(controller.isRemoteWriteBlocked('conn-cfg-a', '/repo/main.ts').blocked, true);

  // 2. Config A with MISSING handshake identity (probe returns no fingerprint) -> MUST HARD-BLOCK!
  const missingOutcome = await reconnectMod.connectAndReconcileSshTarget({
    ide: hostTarget,
    recovery: controller,
    conn: { id: 'conn-cfg-a', name: 'prod-a', params: { host_key_fingerprint: fpA } },
    root: '/repo',
    endpoint: 'deploy@prod-a:22',
    probeHostKey: async () => ({ authenticated: true, observedFingerprint: null }),
    fetchRemoteFile: async () => ({ content: 'const x = "remote";\n', sha256: 'sha-remote' }),
  });
  assert.equal(missingOutcome.observedFingerprint, null, 'must never fall back to configured pin as observed key');
  assert.equal(missingOutcome.plans[0].hostVerification.status, 'unverified');
  assert.match(missingOutcome.plans[0].hostVerification.reason ?? '', /did not provide a verifiable host-key fingerprint/i);
  assert.equal(missingOutcome.plans[0].hostVerification.blocked, true);
  assert.equal(controller.isRemoteWriteBlocked('conn-cfg-a', '/repo/main.ts').blocked, true);

  // 3. No configured fingerprint AND missing handshake identity -> MUST HARD-BLOCK!
  const hostNoPin = makeHost('conn-no-pin', 'ephemeral');
  hostNoPin.setSshTarget = async (id: string, root: string, name?: string | null) => {
    hostNoPin.target = { kind: 'ssh', root, connection_id: id, connection_name: name ?? id };
    return true;
  };
  controller.noteSshDisconnect(hostNoPin, new Error('broken pipe'));
  const noPinOutcome = await reconnectMod.connectAndReconcileSshTarget({
    ide: hostNoPin,
    recovery: controller,
    conn: { id: 'conn-no-pin', name: 'ephemeral', params: {} },
    root: '/repo',
    probeHostKey: async () => ({ authenticated: true, observedFingerprint: null }),
  });
  assert.equal(noPinOutcome.plans[0].hostVerification.status, 'unverified');
  assert.match(noPinOutcome.plans[0].hostVerification.reason ?? '', /No pinned SSH host-key fingerprint/i);
  assert.equal(noPinOutcome.plans[0].hostVerification.blocked, true);

  // 4. Config A with matching authenticated handshake A -> VERIFIED!
  const verifiedOutcome = await reconnectMod.connectAndReconcileSshTarget({
    ide: hostTarget,
    recovery: controller,
    conn: { id: 'conn-cfg-a', name: 'prod-a', params: { host_key_fingerprint: fpA } },
    root: '/repo',
    endpoint: 'deploy@prod-a:22',
    probeHostKey: async () => ({ authenticated: true, observedFingerprint: fpA }),
    fetchRemoteFile: async () => ({ content: 'const x = "base";\nconst y = 2;\n', sha256: 'sha-remote-2' }),
  });
  assert.equal(verifiedOutcome.plans[0].hostVerification.status, 'verified');
  assert.equal(verifiedOutcome.plans[0].hostVerification.blocked, false);
});

test('OT-16.26: delayed reconnect read from Host A is rejected after switching to Host B with same path, and applyPlanResolution blocks cross-host/stale writes', async () => {
  const storage = createMemoryStorage();
  const recStateMod = loadSource(
    new URL('../src/modules/ide/store/ideRemoteRecoveryState.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': { api: {} },
      '../../../lib/components/cm-ide-drafts': { ideWebStorage: () => storage },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      '../../../lib/toast.svelte': { toasts: { info: () => {}, error: () => {} } },
    },
    {},
    { relative: true },
  );
  const controller = recStateMod.ideRemoteRecovery;

  const fpA = 'SHA256:1111111111111111111111111111111111111111111';
  const fpB = 'SHA256:2222222222222222222222222222222222222222222';
  controller.registerHostFingerprint('host-A', fpA, 'dev@host-a:22');
  controller.registerHostFingerprint('host-B', fpB, 'dev@host-b:22');

  const tabA = {
    path: '/repo/main.ts',
    name: 'main.ts',
    content: 'const host = "A-local";\nconst line2 = "base";\n',
    savedContent: 'const host = "A-base";\nconst line2 = "base";\n',
    dirty: true,
    eol: '\n' as const,
    sha256: 'sha-A-base',
    language: 'typescript',
    readOnly: false,
    truncated: false,
    loading: false,
    error: null,
    preview: false,
  };
  const tabB = {
    path: '/repo/main.ts',
    name: 'main.ts',
    content: 'const host = "B-live-untouched";\n',
    savedContent: 'const host = "B-saved";\n',
    dirty: true,
    eol: '\n' as const,
    sha256: 'sha-B-base',
    language: 'typescript',
    readOnly: false,
    truncated: false,
    loading: false,
    error: null,
    preview: false,
  };

  const ideHost = {
    target: { kind: 'ssh' as const, root: '/repo', connection_id: 'host-A', connection_name: 'Host A' },
    tabs: [tabA],
    getBuffer: (p?: string) => ideHost.tabs.find((t) => t.path === (p ?? '/repo/main.ts'))?.content ?? '',
    targetQuery: () => `kind=ssh&connection_id=${ideHost.target.connection_id}`,
    replaceBufferContent: (p: string, next: string) => {
      const t = ideHost.tabs.find((x) => x.path === p);
      if (!t) return false;
      t.content = next;
      return true;
    },
    updateBuffer: (p: string, next: string) => {
      const t = ideHost.tabs.find((x) => x.path === p);
      if (t) t.content = next;
    },
  };

  // 1. Journal & disconnect on Host A for /repo/main.ts, then start reconnect with a DELAYED read.
  controller.noteSshDisconnect(ideHost, new Error('network dropped'));
  const delayedReadA = deferred<{ content: string; sha256: string }>();
  const pendingReconcileA = controller.reconcileOnReconnect(ideHost, fpA, () => delayedReadA.promise);

  // Before Host A's read completes, switch active target to Host B which ALSO has /repo/main.ts open!
  ideHost.target = { kind: 'ssh', root: '/repo', connection_id: 'host-B', connection_name: 'Host B' };
  ideHost.tabs = [tabB];

  // Now complete Host A's delayed read.
  delayedReadA.resolve({
    content: 'const host = "A-base";\nconst line2 = "A-remote";\n',
    sha256: 'sha-A-remote',
  });
  const obsoletePlans = await pendingReconcileA;

  assert.equal(obsoletePlans.length, 0, 'obsolete delayed read from Host A must be rejected after switching to Host B');
  assert.equal(controller.plans.length, 0, 'Host A plan must NOT be published while Host B is active');
  assert.equal(controller.modalOpen, false);
  assert.equal(tabB.savedContent, 'const host = "B-saved";\n', 'Host B savedContent must remain untouched');
  assert.equal(tabB.sha256, 'sha-B-base', 'Host B sha256 must remain untouched');
  assert.equal(tabB.content, 'const host = "B-live-untouched";\n', 'Host B buffer must remain untouched');

  // 2. Build a valid plan on Host A, then switch to Host B BEFORE calling applyPlanResolution:
  ideHost.target = { kind: 'ssh', root: '/repo', connection_id: 'host-A', connection_name: 'Host A' };
  ideHost.tabs = [tabA];
  const plansA = await controller.reconcileOnReconnect(ideHost, fpA, async () => ({
    content: 'const host = "A-base";\nconst line2 = "A-remote";\n',
    sha256: 'sha-A-remote',
  }));
  assert.equal(plansA.length, 1);
  const planA = plansA[0];

  // Switch to Host B (same path /repo/main.ts) and attempt to apply Host A's plan.
  ideHost.target = { kind: 'ssh', root: '/repo', connection_id: 'host-B', connection_name: 'Host B' };
  ideHost.tabs = [tabB];
  assert.throws(
    () => controller.applyPlanResolution(ideHost, planA, 'merge_clean'),
    /target changed|another host/i,
    'applyPlanResolution must reject applying Host A plan while Host B is active',
  );
  assert.equal(tabB.savedContent, 'const host = "B-saved";\n');
  assert.equal(tabB.sha256, 'sha-B-base');
  assert.equal(tabB.content, 'const host = "B-live-untouched";\n');
  assert.equal(
    listRemoteDraftsForConnection('host-A', storage).length,
    1,
    'Host A journal must NOT be cleared when cross-host apply is rejected',
  );

  // 3. Switch back to Host A, mutate tab A buffer while modal is open -> applyPlanResolution rejects & preserves newer edit + journal!
  ideHost.target = { kind: 'ssh', root: '/repo', connection_id: 'host-A', connection_name: 'Host A' };
  ideHost.tabs = [tabA];
  tabA.content = 'const host = "A-local-with-newer-keystroke";\nconst line2 = "base";\n';
  assert.throws(
    () => controller.applyPlanResolution(ideHost, planA, 'merge_clean'),
    /buffer|revision changed/i,
    'applyPlanResolution must reject when buffer changed while reviewing recovery',
  );
  assert.equal(tabA.content, 'const host = "A-local-with-newer-keystroke";\nconst line2 = "base";\n');
  assert.equal(listRemoteDraftsForConnection('host-A', storage).length, 1);
});

test('OT-16.03 R2-1: actual IdeSearchEverywhere picker opens warm symbol via click and Enter within 3s while /ide/search is held pending, preserving stale-query protection', async () => {
  const sharedStorage = createMemoryStorage(5_000_000);
  const rootKey = 'local::/monorepo';
  const targetPath = '/monorepo/services/payments/pkg/ledger_073421.ts';

  const prior = new IdeWarmSymbolIndex(rootKey);
  prior.loadWarmSnapshot(
    rootKey,
    [{ path: targetPath, rev: 1 }],
    [{ name: 'reconcilePaymentLedger', path: targetPath, line: 42, column: 17, kind: 'function', preview: 'export function reconcilePaymentLedger(batchId: string)' }],
  );
  assert.equal(prior.persistToStorage(sharedStorage), true);

  const warmStateMod = loadSource(
    new URL('../src/modules/ide/shell/ideWarmIndexState.svelte.ts', import.meta.url),
    { '../../../lib/components/cm-ide-drafts': { ideWebStorage: () => sharedStorage } },
    {},
    { relative: true },
  );
  const slowServerSearch = deferred<{ items: unknown[]; truncated: boolean }>();
  const helpersMod = loadSource(
    new URL('../src/modules/ide/shell/ideLspAndSearchHelpers.ts', import.meta.url),
    {
      '../../../lib/api/client': { api: { long: { post: () => slowServerSearch.promise } } },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      '../../../lib/toast.svelte': { toasts: { info: () => {}, error: () => {} } },
      '../../../lib/toastError': { toastError: () => {} },
      './ideWarmIndexState.svelte': warmStateMod,
    },
    {},
    { relative: true },
  );

  const opened: Array<{ path: string; line?: number; col?: number; preview?: boolean }> = [];
  const ideMock = {
    target: { kind: 'local', root: '/monorepo', connection_id: null as string | null },
    targetPayload: { kind: 'local', root: '/monorepo' },
    activePath: null as string | null,
    cursorInfo: { line: 1, col: 1 },
    searchError: null as string | null,
    searchResults: [] as Array<{ kind: string; path: string; line?: number; column?: number; preview: string }>,
    searchTruncated: false,
    searchLoading: false,
    searchScopePath: null as string | null,
    searchReplaceMode: false,
    searchEverywhereOpen: true,
    replaceLoading: false,
    searchWorkspace: (q: string, mode: string, opts: Record<string, unknown>) =>
      helpersMod.runSearchWorkspace(ideMock, q, mode, opts),
    openFile: async (p: string, opts: { line?: number; col?: number; preview?: boolean }) => {
      opened.push({ path: p, line: opts?.line, col: opts?.col, preview: opts?.preview });
    },
    jumpTo: () => {},
  };

  const fns = componentFunctions(
    new URL('../src/modules/ide/IdeSearchEverywhere.svelte', import.meta.url),
    ['hasActiveQuery', 'buildSearchOpts', 'close', 'triggerSearch', 'activateRow', 'onKeydown'],
    {
      ide: ideMock,
      ideFindInPath: { recordResults: () => {} },
      cancelWorkspaceSearch: () => helpersMod.cancelWorkspaceSearch(),
      pushIdeNavLocation: () => {},
      persistFindInPathState: () => {},
      tab: 'symbols',
      query: 'reconcilePaymentLedger',
      excludeDepsOnce: false, excludedDepsCount: 0,
      caseSensitive: false,
      wholeWord: false,
      regex: false,
      fileGlob: '',
      effectiveScopePath: undefined,
      focusedFilePath: null,
      actionCtx: {},
      selectedIdx: 0,
      debounceTimer: null,
      searchDebouncing: false,
      pendingSearch: false,
      settledQueryKey: '',
      warmReadyKey: '',
    },
  );
  Object.defineProperties(fns, {
    parsed: { get() { return parseQuickOpenQuery(fns.tab, fns.query); } },
    currentSearchKey: {
      get() {
        return buildQuickOpenSearchKey({
          target: ideMock.target, tab: fns.tab, query: fns.query, cleanQuery: fns.parsed.cleanQuery,
          caseSensitive: fns.caseSensitive, wholeWord: fns.wholeWord, regex: fns.regex, fileGlob: fns.fileGlob,
          scopePath: fns.effectiveScopePath,
        });
      },
    },
    searchFreshness: {
      get() {
        return computeQuickOpenFreshness({
          tab: fns.tab, lineOnly: fns.parsed.lineOnly, hasActiveQuery: fns.query.trim().length > 0,
          pendingSearch: fns.pendingSearch, debouncing: fns.searchDebouncing,
          currentSearchKey: fns.currentSearchKey, settledQueryKey: fns.settledQueryKey,
          warmReadyKey: fns.warmReadyKey, resultCount: ideMock.searchResults.length,
        });
      },
    },
    warmHitsReady: { get() { return fns.searchFreshness.warmHitsReady; } },
    resultsStale: { get() { return fns.searchFreshness.resultsStale; } },
    visibleRows: { get() { return ideMock.searchResults.map((item) => ({ kind: 'hit', item, groupStart: false })); } },
  });

  // 1) Trigger Symbols search while /ide/search is held pending indefinitely (>3s).
  const t0 = performance.now();
  fns.triggerSearch(0);
  await new Promise((r) => setTimeout(r, 10));

  assert.equal(fns.pendingSearch, true, '/ide/search must still be pending');
  assert.equal(fns.warmHitsReady, true, 'warm hits verified for current query and target must be ready immediately');
  assert.equal(fns.resultsStale, false, 'verified warm hits must NOT be disabled as stale');
  assert.equal(fns.visibleRows.length, 1);

  // 2) Click warm row -> opens ledger_073421.ts at line 42 well under 3s while server is still pending!
  fns.activateRow(fns.visibleRows[0], {});
  const clickMs = performance.now() - t0;
  assert.equal(opened.length, 1);
  assert.equal(opened[0].path, targetPath);
  assert.equal(opened[0].line, 42);
  assert.ok(clickMs < 3000, `click activation took ${clickMs.toFixed(1)}ms`);

  // 3) Re-trigger and press Enter while /ide/search is still pending -> opens immediately without restarting search!
  fns.triggerSearch(0);
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(fns.pendingSearch, true);
  assert.equal(fns.warmHitsReady, true);
  fns.onKeydown({ key: 'Enter', shiftKey: false, metaKey: false, ctrlKey: false, altKey: false, isComposing: false, keyCode: 13, preventDefault() {} });
  assert.equal(opened.length, 2, 'Enter must activate verified warm row instead of restarting search');
  assert.equal(opened[1].path, targetPath);
  assert.equal(opened[1].line, 42);

  // 4) Stale-query protection: changing the query invalidates warmHitsReady and disables activation!
  fns.triggerSearch(0);
  await new Promise((r) => setTimeout(r, 10));
  assert.equal(fns.warmHitsReady, true);
  fns.query = 'differentUnverifiedSymbol';
  assert.equal(fns.warmHitsReady, false);
  assert.equal(fns.resultsStale, true, 'changing query must mark previous warm hits stale');
  fns.activateRow(fns.visibleRows[0], {});
  assert.equal(opened.length, 2, 'stale warm hit must NOT activate for a different query');

  // Target-switch protection: switching workspace root also invalidates warm hits!
  fns.query = 'reconcilePaymentLedger';
  assert.equal(fns.warmHitsReady, true);
  ideMock.target = { kind: 'local', root: '/other-repo', connection_id: null };
  assert.equal(fns.warmHitsReady, false);
  assert.equal(fns.resultsStale, true);

  slowServerSearch.resolve({ items: [], truncated: false });
});

test('OT-16.03 R2-2: partial search response merges symbols without dropping sibling symbols (beta survives alpha-only response and reopen)', async () => {
  const storage = createMemoryStorage(5_000_000);
  const rootKey = 'local::/repo';
  const filePath = '/repo/src/math.ts';

  const idx = new IdeWarmSymbolIndex(rootKey, { chunkSize: 100 });
  idx.loadWarmSnapshot(
    rootKey,
    [{ path: filePath, rev: 1 }],
    [
      { name: 'alpha', path: filePath, line: 10, column: 1, kind: 'function', preview: 'export function alpha()' },
      { name: 'beta', path: filePath, line: 25, column: 1, kind: 'function', preview: 'export function beta()' },
    ],
  );
  assert.equal(idx.search('alpha', { mode: 'symbols' }).items.length, 1);
  assert.equal(idx.search('beta', { mode: 'symbols' }).items.length, 1);

  // Server responds to an "alpha"-only query with ONLY alpha from /repo/src/math.ts!
  idx.ingestSearchItems([
    { kind: 'symbol', path: filePath, line: 10, column: 1, preview: 'alpha', symbol_kind: 'function' },
  ]);
  await idx.whenIdle();

  // Both alpha AND beta must remain searchable after updates drain!
  assert.equal(idx.search('alpha', { mode: 'symbols' }).items[0]?.path, filePath);
  assert.equal(idx.search('beta', { mode: 'symbols' }).items[0]?.path, filePath, 'beta must survive alpha-only partial search response');
  assert.equal(idx.search('beta', { mode: 'symbols' }).items[0]?.line, 25);

  // Persist snapshot and reopen into a brand-new index -> beta MUST survive reopen!
  assert.equal(idx.persistToStorage(storage), true);
  const reopened = new IdeWarmSymbolIndex(rootKey);
  assert.equal(reopened.hydrateFromStorage(storage, rootKey), true);
  assert.equal(reopened.search('alpha', { mode: 'symbols' }).items[0]?.path, filePath);
  assert.equal(reopened.search('beta', { mode: 'symbols' }).items[0]?.path, filePath, 'beta must survive persisted snapshot reopen');
  assert.equal(reopened.search('beta', { mode: 'symbols' }).items[0]?.line, 25);

  // Full file update (`ingestFileSymbols`) still replaces the file's symbol list when beta is genuinely removed.
  idx.ingestFileSymbols(filePath, [{ name: 'alpha', kind: 'function', line: 10, end_line: 12, children: [] }]);
  await idx.whenIdle();
  assert.equal(idx.search('beta', { mode: 'symbols' }).items.length, 0);
});

test('OT-16.26 R2-1: reconnect with default autosave enabled and non-overlapping remote edit sends ZERO PUTs until explicit user approval', async () => {
  const storage = createMemoryStorage();
  const fp = 'SHA256:VerifiedSshHostKeyAutosaveTest1234567890AB';
  const base = 'const line1 = "base";\nconst line2 = "same";\nconst line3 = "same";\nconst line4 = "base";\n';
  const localEdit = 'const line1 = "local-edit";\nconst line2 = "same";\nconst line3 = "same";\nconst line4 = "base";\n';
  const remoteEdit = 'const line1 = "base";\nconst line2 = "same";\nconst line3 = "same";\nconst line4 = "remote-edit";\n';

  class FakeApiError extends Error {
    status: number;
    constructor(status: number, msg: string) { super(msg); this.status = status; }
  }

  let putAttempts = 0;
  let simulateDisconnect = true;
  const apiMock = {
    get: async () => ({ path: '/srv/app/app.ts', content: remoteEdit, sha256: 'sha-remote-2', read_only: false, truncated: false, binary: false }),
    put: async () => {
      putAttempts += 1;
      if (simulateDisconnect) throw new FakeApiError(502, 'SSH connection reset by peer');
      throw new FakeApiError(409, 'Conflict');
    },
  };
  const prefs = { autoSave: true, localHistoryEnabled: false, localHistoryRetentionDays: 7, maxOpenTabs: 20 };
  const cache = new Map();
  const imports = {
    svelte: { tick: async () => {} },
    '../../../lib/api/client': { api: apiMock, ApiError: FakeApiError, getToken: () => '', laneFetch: () => { throw new Error('unused'); } },
    '../../../lib/components/cm-ide-drafts': {
      ideWebStorage: () => storage,
      ideHistoryKey: (p: string, c?: string | null) => (c ? `${p}?\0ssh:${c}` : p),
      readIdeUndoDraft: () => null,
      removeIdeUndoDraft: () => {},
      writeIdeUndoDraftImmediate: () => {},
    },
    '../../../lib/components/cm-ide-prefs': { readIdePreferences: () => prefs },
    '../../../lib/confirm.svelte': { confirmer: { ask: async () => true, choose: async () => ({ value: 'discard' }) } },
    '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
    '../../../lib/toast.svelte': { toasts: { info: () => {}, error: () => {}, success: () => {} } },
    '../../../lib/toastError': { toastError: () => {} },
    '../../../lib/ideProjectsModel': { loadNamedIdeProjectsLocal: () => [], saveNamedIdeProjectsLocal: () => {} },
    '../../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { rootsForLocal: () => [], saveRootsForLocal: () => {} } },
    '../../../lib/storage': { lsGet: () => null, lsSet: () => {}, lsRemove: () => {} },
    '../../../lib/idePreferences.svelte': { idePreferences: { current: { eslintFixOnSave: false, autoSave: true } } },
  };
  const recStateMod = loadSource(new URL('../src/modules/ide/store/ideRemoteRecoveryState.svelte.ts', import.meta.url), imports, {}, { relative: true }, cache);
  const bufMod = loadSource(new URL('../src/modules/ide/store/ideBufferPerf.ts', import.meta.url), { ...imports, './ideRemoteRecoveryState.svelte': recStateMod }, {}, { relative: true }, cache);
  const helpersMod = loadSource(new URL('../src/modules/ide/shell/ideProjectHelpers.ts', import.meta.url), imports, {}, { relative: true }, cache);
  const reconnectMod = loadSource(new URL('../src/modules/ide/store/ideSshReconnect.ts', import.meta.url), { ...imports, './ideRemoteRecoveryState.svelte': recStateMod }, {}, { relative: true }, cache);
  const savePrepMod = loadSource(
    new URL('../src/modules/ide/editor/ideSavePrep.ts', import.meta.url),
    {
      ...imports,
      '../store/ideBufferPerf': bufMod,
      '../store/ideLazyModules': { loadLspMod: async () => ({}) },
      '../store/ideRemoteRecoveryState.svelte': recStateMod,
    },
  );

  const controller = recStateMod.ideRemoteRecovery;
  controller.registerHostFingerprint('ssh-auto', fp, 'deploy@prod:22');
  const perf = new bufMod.IdeBufferPerfController();
  const tab = {
    path: '/srv/app/app.ts', name: 'app.ts', content: localEdit, savedContent: base, dirty: true,
    eol: '\n' as const, sha256: 'sha-base-1', language: 'typescript', readOnly: false, truncated: false, loading: false, error: null, preview: false,
  };
  const ideHost: any = {
    target: { kind: 'ssh', root: '/srv/app', connection_id: 'ssh-auto', connection_name: 'prod' },
    targetPayload: { kind: 'ssh', root: '/srv/app', connection_id: 'ssh-auto', project_folders: ['/srv/app'] },
    tabs: [tab],
    activePath: tab.path,
    splitPath: null,
    canEditCollab: true,
    collabIsGuest: false,
    formatOnSave: false,
    resolvePath: (p: string) => p,
    getBuffer: (p?: string) => perf.getBuffer(ideHost, p ?? tab.path),
    targetQuery: (extra: Record<string, string> = {}) => new URLSearchParams({ kind: 'ssh', connection_id: 'ssh-auto', ...extra }).toString(),
    replaceBufferContent: (p: string, next: string) => { const t = ideHost.tabs.find((x: any) => x.path === p); if (t) t.content = next; return true; },
    updateBuffer: (p: string, next: string) => { const t = ideHost.tabs.find((x: any) => x.path === p); if (t) t.content = next; },
    isRemoteWriteBlocked: (p: string) => controller.isRemoteWriteBlocked('ssh-auto', p),
    saveFile: (p?: string, force = false, o: { silent?: boolean } = {}) => savePrepMod.saveEditorFile(ideHost, perf, p, force, o),
    loadGutter: async () => {},
    loadSymbols: async () => {},
    syncWorkspacePort: () => {},
    setSshTarget: async (connId: string, root: string) => {
      // Simulate real setSshTarget calling confirmDiscardOnSwitch even if switching!
      const ok = await helpersMod.confirmDiscardOnSwitch(
        ideHost, perf, () => perf.flushDirtyAutoSave(ideHost), (p: string) => ideHost.saveFile(p),
      );
      if (!ok) return false;
      ideHost.target = { kind: 'ssh', root, connection_id: connId, connection_name: 'prod' };
      return true;
    },
  };

  // 1) Initial SSH save fails with disconnect -> marks disconnected + journals draft.
  assert.equal(await ideHost.saveFile('/srv/app/app.ts'), false);
  assert.equal(putAttempts, 1, 'initial save attempt triggered disconnect');
  assert.equal(controller.isConnectionDisconnected('ssh-auto'), true);
  assert.equal(controller.isRemoteWriteBlocked('ssh-auto', '/srv/app/app.ts').blocked, true, 'disconnect must immediately block remote writes');

  // 2) Link comes back online, remote line 4 changed; autosave is ON!
  simulateDisconnect = false;
  putAttempts = 0;

  // Even a direct autosave flush OR conflict retry must send ZERO PUTs while disconnected/recovering!
  await perf.flushDirtyAutoSave(ideHost);
  assert.equal(putAttempts, 0, 'autosave flush while disconnected must send ZERO PUTs');

  const outcome = await reconnectMod.connectAndReconcileSshTarget({
    ide: ideHost,
    recovery: controller,
    conn: { id: 'ssh-auto', name: 'prod', params: { host_key_fingerprint: fp } },
    root: '/srv/app',
    endpoint: 'deploy@prod:22',
    probeHostKey: async () => ({ authenticated: true, observedFingerprint: fp }),
    fetchRemoteFile: async () => ({ content: remoteEdit, sha256: 'sha-remote-2' }),
  });

  assert.equal(outcome.connected, true);
  assert.equal(outcome.plans.length, 1);
  assert.equal(outcome.plans[0].verdict, 'clean_merge');
  assert.equal(putAttempts, 0, 'ZERO PUTs allowed during reconnect before user explicitly approves and saves');
  assert.equal(controller.isRemoteWriteBlocked('ssh-auto', '/srv/app/app.ts').blocked, true, 'pending recovery plan must continue blocking saves until user approves');

  // Even calling saveFile while the recovery plan is pending must send ZERO PUTs!
  assert.equal(await ideHost.saveFile('/srv/app/app.ts', false, { silent: true }), false);
  assert.equal(putAttempts, 0);
});

test('OT-16.26 R2-2: production probeSshObservedHostKey requires authenticated ok:true, ignores error text, and handles matching/mismatched/missing/failed responses', async () => {
  const storage = createMemoryStorage();
  const fpA = 'SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA';
  const fpB = 'SHA256:BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB';
  const cache = new Map();
  const imports = {
    '../../../lib/api/client': { api: {} },
    '../../../lib/components/cm-ide-drafts': { ideWebStorage: () => storage },
    '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
    '../../../lib/toast.svelte': { toasts: { info: () => {}, error: () => {} } },
  };
  const recStateMod = loadSource(new URL('../src/modules/ide/store/ideRemoteRecoveryState.svelte.ts', import.meta.url), imports, {}, { relative: true }, cache);
  const reconnectMod = loadSource(new URL('../src/modules/ide/store/ideSshReconnect.ts', import.meta.url), imports, {}, { relative: true }, cache);
  const controller = recStateMod.ideRemoteRecovery;

  // 1) Matching authenticated ok:true probe
  const matchProbe = await reconnectMod.probeSshObservedHostKey('conn-1', async () => ({
    ok: true, message: 'ok', observed_host_key_fingerprint: fpA,
  }));
  assert.equal(matchProbe.authenticated, true);
  assert.equal(matchProbe.observedFingerprint, fpA);

  // 2) Mismatched authenticated ok:true probe
  const mismatchProbe = await reconnectMod.probeSshObservedHostKey('conn-1', async () => ({
    ok: true, message: 'ok', observed_host_key_fingerprint: fpB,
  }));
  assert.equal(mismatchProbe.authenticated, true);
  assert.equal(mismatchProbe.observedFingerprint, fpB);

  // 3) Real current /connections/{id}/test ok:true with message "ok" and NO fingerprint -> missing (null), never guessed
  const missingProbe = await reconnectMod.probeSshObservedHostKey('conn-1', async () => ({
    ok: true, message: 'ok', latency_ms: 42,
  }));
  assert.equal(missingProbe.authenticated, true);
  assert.equal(missingProbe.observedFingerprint, null);

  // 4) Failed probe (ok:false) containing fpA in error detail AND host_key_fingerprint -> MUST disregard error text and return unauthenticated null!
  const failedProbe = await reconnectMod.probeSshObservedHostKey('conn-1', async () => ({
    ok: false,
    message: `Host key verification failed (${fpA})`,
    detail: `Offending key: ${fpA}`,
    host_key_fingerprint: fpA,
  }));
  assert.equal(failedProbe.authenticated, false);
  assert.equal(failedProbe.observedFingerprint, null);

  // Drive connectAndReconcileSshTarget with an unauthenticated probe that tries to supply fpA -> MUST hard-block!
  const tab = {
    path: '/srv/app/a.ts', name: 'a.ts', content: 'local\n', savedContent: 'base\n', dirty: true,
    eol: '\n' as const, sha256: 'sha-0', language: 'typescript', readOnly: false, truncated: false, loading: false, error: null, preview: false,
  };
  const ideHost: any = {
    target: { kind: 'ssh', root: '/srv/app', connection_id: 'conn-1', connection_name: 'prod' },
    tabs: [tab],
    getBuffer: () => tab.content,
    targetQuery: () => 'kind=ssh&connection_id=conn-1',
    replaceBufferContent: (_p: string, next: string) => { tab.content = next; return true; },
    updateBuffer: (_p: string, next: string) => { tab.content = next; },
    setSshTarget: async () => true,
  };
  controller.registerHostFingerprint('conn-1', fpA, 'deploy@prod:22');
  controller.noteSshDisconnect(ideHost, new Error('broken pipe'));

  const failedOutcome = await reconnectMod.connectAndReconcileSshTarget({
    ide: ideHost,
    recovery: controller,
    conn: { id: 'conn-1', name: 'prod', params: { host_key_fingerprint: fpA } },
    root: '/srv/app',
    probeHostKey: async () => ({ authenticated: false, observedFingerprint: fpA }),
  });
  assert.equal(failedOutcome.authenticated, false);
  assert.equal(failedOutcome.observedFingerprint, null, 'unauthenticated probe fingerprint must be discarded');
  assert.equal(failedOutcome.plans[0].hostVerification.blocked, true);
  assert.equal(failedOutcome.plans[0].hostVerification.status, 'unverified');
});

test('OT-16.26 R2-3: same-target reconnect preserves dirty tab (autosave off), and recovery after real target reset restores merged text into an editable tab', async () => {
  const storage = createMemoryStorage();
  const fp = 'SHA256:SameTargetAndResetTabRecoveryKey1234567890';
  const base = 'const a = 1;\nconst b = 2;\n';
  const localEdit = 'const a = 10;\nconst b = 2;\n';
  const remoteEdit = 'const a = 1;\nconst b = 20;\n';
  const expectedMerged = 'const a = 10;\nconst b = 20;\n';

  const recStateMod = loadSource(
    new URL('../src/modules/ide/store/ideRemoteRecoveryState.svelte.ts', import.meta.url),
    {
      '../../../lib/api/client': { api: {} },
      '../../../lib/components/cm-ide-drafts': { ideWebStorage: () => storage },
      '../../../lib/loadError': { loadErrorText: (e: unknown) => String(e) },
      '../../../lib/toast.svelte': { toasts: { info: () => {}, error: () => {} } },
    },
    {},
    { relative: true },
  );
  const controller = recStateMod.ideRemoteRecovery;
  controller.registerHostFingerprint('ssh-tab', fp, 'deploy@srv:22');

  // Part A: Real IdeStore.setSshTarget preserves dirty tabs on same-target reconnect (autosave off, zero discard prompt)!
  const noop = () => {};
  let discardPrompts = 0;
  let treeLoads = 0;
  const realStore = loadSource(
    new URL('../src/modules/ide/ideStore.svelte.ts', import.meta.url),
    {
      '../../lib/api/client': { api: { bg: { get: async () => null } }, ApiError: class extends Error {} },
      '../../lib/fileUri': { fileUriToPath: (u: string) => u, pathToFileUri: (p: string) => p },
      '../../lib/idePreferences.svelte': { idePreferences: { current: { autoSave: false, maxOpenTabs: 20 } } },
      '../../lib/ideWorkspacePort.svelte': { ideWorkspacePort: { publish: noop, rootsForLocal: () => [] } },
      '../../lib/live': { appLive: { on: () => noop } },
      '../../lib/poll': {},
      '../../lib/storage': { lsGet: () => null, lsSet: noop, lsRemove: noop },
      '../../lib/stores/workspace.svelte': { SCRATCH_WORKSPACE_ID: 'scratch', ws: { sessions: [], workspaces: [], current: null, listSettled: true } },
      '../../lib/toastError': { toastError: noop },
      './ideTargetRequest': loadSource(new URL('../src/modules/ide/ideTargetRequest.ts', import.meta.url), {}),
      './shell/ideProjectHelpers': new Proxy(
        {
          canonicalizeLocalProjectPath: (p: string) => p,
          normalizeRootPath: (p: string) => p.replace(/\/+$/, ''),
          confirmDiscardOnSwitch: async () => { discardPrompts += 1; return true; },
        },
        { get: (t, k) => (k in t ? t[k as keyof typeof t] : noop) },
      ),
      './editor/ideSavePrep': { queueFormat: noop, saveEditorFile: async () => false },
      './store/ideSelection': { applyFallbackPrefixSuffix: () => '', computeFallbackSelection: () => null },
      './store/ideBufferPerf': {
        IdeBufferPerfController: class { flushAll() {} flushAndSnapshotAll() {} resetAll() {} scheduleGutter() {} scheduleSymbols() {} recordEdit(_h: any, p: string, c: string) { const t = realStore.tabs.find((x: any) => x.path === p); if (t) { t.content = c; t.dirty = c !== t.savedContent; } return true; } isTabDirty(t: any) { return t.dirty; } getBuffer(_h: any, p: string) { return realStore.tabs.find((x: any) => x.path === p)?.content ?? ''; } cancelHiddenLoads() {} liveBuffers = new Map(); },
        loadWorkspaceOpenTabs: () => null, nextTabAccessStamp: () => 1, performAgentEdit: noop, performCloseTab: noop, performOpenFile: noop, saveWorkspaceOpenTabs: noop,
      },
      './store/ideStateSlices.svelte': {
        IdeCollabState: class { reset() {} }, IdeDebugState: class { sessions = []; reset() {} }, IdeTargetEnvState: class { reset() {} },
        computeIdeProjectRoots: () => [], sortedProjectFolders: () => [], fetchIdeWorkspaceTree: noop,
        loadIdeWorkspaceTree: async () => { treeLoads += 1; },
        persistIdeTreeExpansion: noop, relistIdeTreeDir: noop, toggledExpansion: () => ({}), withoutAutoExpandingNewRoots: (x: any) => x,
        normalizePathDiagnostics: () => [], onIdeTargetReset: noop, performCloseTabBatch: noop, performCloseTabsToRight: noop,
        resetTargetLifecycleState: noop, syncAdditionalRootsFromEnvState: noop,
      },
      './store/ideTabOrder': { cycleTabPath: () => null, reorderTabs: (t: unknown) => t },
      './search/ideFindInPathState.svelte': { ideFindInPath: {} },
      './store/ideParkedRuns': { setParkedRunReopener: noop },
      './store/ideRunStop': { restartRun: noop, showIdeRun: noop, stopIdeRun: noop },
      './store/ideLazyModules': { debugEnvLoaded: () => false, lspRequested: () => false, loadCollabMod: noop, loadDebugEnvMod: async () => ({ fetchEnvironments: async () => {} }), loadLspMod: noop, loadProjMod: async () => ({ leaveProjectForSsh: noop }), loadRepoActionsMod: noop },
      './store/ideRepoTestAndBuildTags': { resolveRepoGoBuildTags: () => [], resolveRepoRootForPath: () => '/srv/app' },
      './store/ideLaunchGuard': { prepareLaunch: noop },
      './store/ideDebugHub': { IdeDebugHub: class { dropAll() {} } },
      './store/ideConflictMerge': { resolveConflictOriginForFile: () => ({ kind: 'external', label: 'External' }) },
      './store/ideAgentWriteProvenance': { attachIdeAgentWriteProvenance: () => noop, reconcileAgentWriteWithDisk: () => null },
      './shell/pickerDraft': { newPickerDraft: () => ({}) },
      './store/ideTypes': {},
    },
    {},
    { relative: false },
  ).ide;

  realStore.target = { kind: 'ssh', workspace_id: null, root: '/srv/app', connection_id: 'ssh-tab', connection_name: 'prod' };
  const dirtyTab = {
    path: '/srv/app/app.ts', name: 'app.ts', content: localEdit, savedContent: base, dirty: true,
    eol: '\n' as const, sha256: 'sha-base', language: 'typescript', readOnly: false, truncated: false, loading: false, error: null, preview: false,
  };
  realStore.tabs = [dirtyTab];
  realStore.activePath = '/srv/app/app.ts';

  controller.noteSshDisconnect(realStore, new Error('SSH connection reset'));
  assert.equal(await realStore.setSshTarget('ssh-tab', '/srv/app', 'prod'), true);
  assert.equal(discardPrompts, 0, 'same-target reconnect must NOT prompt to discard dirty tabs');
  assert.equal(treeLoads, 1);
  assert.equal(realStore.tabs.length, 1, 'same-target reconnect must preserve dirty tab');
  assert.equal(realStore.tabs[0].content, localEdit);

  const samePlans = await controller.reconcileOnReconnect(realStore, fp, async () => ({ content: remoteEdit, sha256: 'sha-remote-2' }));
  assert.equal(samePlans.length, 1);
  controller.applyPlanResolution(realStore, samePlans[0], 'merge_clean');
  assert.equal(realStore.tabs[0].content, expectedMerged, 'merged text must appear in preserved dirty tab');
  assert.equal(realStore.tabs[0].dirty, true);
  assert.equal(realStore.tabs[0].sha256, 'sha-remote-2');

  // Part B: Even after a full target reset (tabs wiped and another file open), Merge restores an editable tab carrying the merged text!
  controller.registerHostFingerprint('ssh-reset', fp, 'deploy@srv:22');
  const resetHost: any = {
    target: { kind: 'ssh', workspace_id: null, root: '/srv/app', connection_id: 'ssh-reset', connection_name: 'prod' },
    tabs: [{
      path: '/srv/app/app.ts', name: 'app.ts', content: localEdit, savedContent: base, dirty: true,
      eol: '\n' as const, sha256: 'sha-base', language: 'typescript', readOnly: false, truncated: false, loading: false, error: null, preview: false,
    }],
    activePath: '/srv/app/app.ts',
    getBuffer: (p?: string) => resetHost.tabs.find((t: any) => t.path === (p ?? resetHost.activePath))?.content ?? '',
    targetQuery: () => 'kind=ssh&connection_id=ssh-reset',
    replaceBufferContent: (p: string, next: string) => { const t = resetHost.tabs.find((x: any) => x.path === p); if (!t) return false; t.content = next; return true; },
    updateBuffer: (p: string, next: string) => { const t = resetHost.tabs.find((x: any) => x.path === p); if (t) t.content = next; },
  };
  controller.noteSshDisconnect(resetHost, new Error('SSH connection reset'));
  // Simulate target reset wiping all tabs and user having another file open!
  resetHost.tabs = [{
    path: '/srv/app/other.ts', name: 'other.ts', content: '// other file\n', savedContent: '// other file\n', dirty: false,
    eol: '\n' as const, sha256: 'sha-other', language: 'typescript', readOnly: false, truncated: false, loading: false, error: null, preview: false,
  }];
  resetHost.activePath = '/srv/app/other.ts';

  const resetPlans = await controller.reconcileOnReconnect(resetHost, fp, async () => ({ content: remoteEdit, sha256: 'sha-remote-2' }));
  assert.equal(resetPlans.length, 1);

  // Choosing Merge while another file is active MUST restore an editable tab for /srv/app/app.ts with merged text!
  const res = controller.applyPlanResolution(resetHost, resetPlans[0], 'merge_clean');
  assert.equal(res.remoteWritten, false);
  const restoredTab = resetHost.tabs.find((t: any) => t.path === '/srv/app/app.ts');
  assert.ok(restoredTab, 'merged file must be opened in an editable tab instead of silently dropping the plan');
  assert.equal(restoredTab.readOnly, false);
  assert.equal(restoredTab.content, expectedMerged, 'merged text must appear verbatim in the restored editable tab');
  assert.equal(restoredTab.savedContent, remoteEdit);
  assert.equal(restoredTab.sha256, 'sha-remote-2');
  assert.equal(restoredTab.dirty, true);
  assert.equal(resetHost.activePath, '/srv/app/app.ts', 'restored tab becomes active so user can review & save');
  assert.equal(controller.plans.length, 0);
});
