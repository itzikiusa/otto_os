// Reactive Svelte 5 controller for Remote SSH unsaved-draft recovery & host verification (OT-16.26).

import { api } from '../../../lib/api/client';
import { ideWebStorage } from '../../../lib/components/cm-ide-drafts';
import { loadErrorText } from '../../../lib/loadError';
import { toasts } from '../../../lib/toast.svelte';
import {
  buildRemoteRecoveryPlan,
  isSshDisconnectError,
  listRemoteDraftsForConnection,
  markRemoteConnectionDisconnected,
  normalizeHostKeyFingerprint,
  pinHostFingerprint,
  readPinnedHostFingerprints,
  readRemoteBackups,
  recordRemoteDraftSnapshot,
  removeRemoteDraftSnapshot,
  resolveRemoteRecoveryPlan,
  verifyHostKeyIdentity,
  type HostKeyVerificationResult,
  type RemoteDraftBackup,
  type RemoteDraftSnapshot,
  type RemoteRecoveryAction,
  type RemoteRecoveryPlan,
  type RemoteRecoveryResolution,
} from './ideRemoteRecovery';
import {
  detectIdeLanguage,
  ideBasename,
  ideTargetKey,
  normalizeEditorLf,
  type IdeFileReadResp,
  type IdeOpenTab,
  type IdeTargetSpec,
} from './ideTypes';

export interface RemoteRecoveryIdeHost {
  readonly target: IdeTargetSpec;
  tabs: IdeOpenTab[];
  activePath?: string | null;
  getBuffer(path?: string): string;
  targetQuery(extra?: Record<string, string | boolean | null | undefined>): string;
  replaceBufferContent(path: string, nextContent: string): boolean;
  updateBuffer(path: string, content: string): void;
}

interface PlanSessionBinding {
  connectionId: string;
  root: string;
  targetKey: string;
  generation: number;
  tabRef: IdeOpenTab | null;
  draftUpdatedAt: number;
  draftUnsavedText: string;
  draftBaseSha256: string;
  draftBaseText: string;
}

class IdeRemoteRecoveryController {
  disconnectedAtByConn = $state<Record<string, number>>({});
  reconnectingByConn = $state<Record<string, boolean>>({});
  blockedByConn = $state<Record<string, HostKeyVerificationResult>>({});
  plans = $state.raw<RemoteRecoveryPlan[]>([]);
  activePlanIndex = $state(0);
  modalOpen = $state(false);
  reconciling = $state(false);
  lastError = $state<string | null>(null);
  backups = $state.raw<RemoteDraftBackup[]>(readRemoteBackups(ideWebStorage()));

  private pinnedFingerprints: Record<string, string> = readPinnedHostFingerprints(ideWebStorage());
  private endpointsByConn = new Map<string, string>();
  private generation = 0;
  private planBindings = new Map<string, PlanSessionBinding>();

  beginReconnect(connectionId: string | null | undefined): void {
    if (!connectionId) return;
    this.reconnectingByConn = { ...this.reconnectingByConn, [connectionId]: true };
  }

  endReconnect(connectionId: string | null | undefined): void {
    if (!connectionId || !(connectionId in this.reconnectingByConn)) return;
    const next = { ...this.reconnectingByConn };
    delete next[connectionId];
    this.reconnectingByConn = next;
  }

  get activePlan(): RemoteRecoveryPlan | null {
    return this.plans[this.activePlanIndex] ?? this.plans[0] ?? null;
  }

  get hasPendingPlans(): boolean {
    return this.plans.length > 0;
  }

  pinnedFingerprintFor(connectionId: string | null | undefined): string {
    if (!connectionId) return '';
    return this.pinnedFingerprints[connectionId] ?? '';
  }

  registerHostFingerprint(
    connectionId: string | null | undefined,
    fingerprint: string | null | undefined,
    hostEndpoint?: string | null,
  ): void {
    if (!connectionId) return;
    if (hostEndpoint) this.endpointsByConn.set(connectionId, hostEndpoint);
    const norm = normalizeHostKeyFingerprint(fingerprint);
    if (!norm) return;
    const saved = pinHostFingerprint(connectionId, norm, ideWebStorage());
    if (saved) this.pinnedFingerprints[connectionId] = saved;
  }

  /** Continuously journal dirty SSH tab state locally so a drop never loses unsaved edits. */
  journalRemoteTab(
    target: Pick<IdeTargetSpec, 'kind' | 'connection_id' | 'connection_name'>,
    tab: Pick<IdeOpenTab, 'path' | 'savedContent' | 'sha256' | 'eol' | 'readOnly' | 'truncated' | 'loading' | 'error'>,
    liveContent: string,
    hostKeyFingerprint?: string | null,
  ): RemoteDraftSnapshot | null {
    if (target.kind !== 'ssh' || !target.connection_id) return null;
    if (tab.readOnly || tab.truncated || tab.loading || tab.error) return null;
    const fp = normalizeHostKeyFingerprint(hostKeyFingerprint) || this.pinnedFingerprintFor(target.connection_id);
    if (fp && !this.pinnedFingerprints[target.connection_id]) {
      this.registerHostFingerprint(target.connection_id, fp);
    }
    return recordRemoteDraftSnapshot(
      {
        connectionId: target.connection_id,
        connectionName: target.connection_name ?? target.connection_id,
        hostEndpoint: this.endpointsByConn.get(target.connection_id) ?? '',
        hostKeyFingerprint: fp,
        remotePath: tab.path,
        baseText: tab.savedContent,
        baseSha256: tab.sha256 ?? '',
        unsavedLocalText: liveContent,
        eol: tab.eol ?? '\n',
      },
      ideWebStorage(),
    );
  }

  /** Mark all dirty SSH tabs preserved on disconnect; never drops local edits. */
  noteSshDisconnect(
    host: Pick<RemoteRecoveryIdeHost, 'target' | 'tabs' | 'getBuffer'>,
    reason?: unknown,
  ): RemoteDraftSnapshot[] {
    const connId = host.target.kind === 'ssh' ? host.target.connection_id : null;
    if (!connId) return [];
    const now = Date.now();
    for (let i = 0; i < host.tabs.length; i++) {
      const tab = host.tabs[i];
      if (tab.loading || tab.error || tab.readOnly || tab.truncated) continue;
      const live = host.getBuffer(tab.path);
      if (live !== tab.savedContent) {
        this.journalRemoteTab(host.target, tab, live);
      }
    }
    const awaiting = markRemoteConnectionDisconnected(connId, now, ideWebStorage());
    this.disconnectedAtByConn = { ...this.disconnectedAtByConn, [connId]: now };
    if (reason) this.lastError = loadErrorText(reason);
    return awaiting;
  }

  /** Inspect an SSH save/read failure and preserve dirty drafts if the link dropped. */
  notePossibleSshError(
    host: Pick<RemoteRecoveryIdeHost, 'target' | 'tabs' | 'getBuffer'>,
    err: unknown,
    status?: number | null,
  ): boolean {
    if (host.target.kind !== 'ssh' || !host.target.connection_id) return false;
    if (!isSshDisconnectError(err, status)) return false;
    this.noteSshDisconnect(host, err);
    return true;
  }

  isConnectionDisconnected(connectionId: string | null | undefined): boolean {
    return Boolean(connectionId && connectionId in this.disconnectedAtByConn);
  }

  hasDraftsForConnection(connectionId: string | null | undefined): boolean {
    if (!connectionId) return false;
    return listRemoteDraftsForConnection(connectionId, ideWebStorage()).length > 0;
  }

  /** Advance session generation and drop plans bound to another target when switching hosts/roots. */
  invalidateTargetSession(nextTarget?: Pick<IdeTargetSpec, 'kind' | 'connection_id' | 'root'> | null): void {
    this.generation += 1;
    const nextKey = nextTarget ? ideTargetKey(nextTarget) : null;
    const kept: RemoteRecoveryPlan[] = [];
    for (let i = 0; i < this.plans.length; i++) {
      const p = this.plans[i];
      const b = this.planBindings.get(p.draft.key);
      if (nextKey && b && b.targetKey === nextKey) kept.push(p);
      else this.planBindings.delete(p.draft.key);
    }
    if (kept.length !== this.plans.length) {
      this.plans = kept;
      this.activePlanIndex = Math.min(this.activePlanIndex, Math.max(0, kept.length - 1));
      if (kept.length === 0) this.modalOpen = false;
    }
  }

  /** Record a live host-key verification result for `connectionId` without mutating pinned keys. */
  recordHostVerification(
    connectionId: string | null | undefined,
    expectedFingerprint: string | null | undefined,
    observedFingerprint: string | null | undefined,
  ): HostKeyVerificationResult {
    const check = verifyHostKeyIdentity(expectedFingerprint, observedFingerprint);
    if (connectionId) {
      if (check.blocked) {
        this.blockedByConn = { ...this.blockedByConn, [connectionId]: check };
      } else if (connectionId in this.blockedByConn) {
        const next = { ...this.blockedByConn };
        delete next[connectionId];
        this.blockedByConn = next;
      }
    }
    return check;
  }

  blockedVerificationFor(connectionId: string | null | undefined): HostKeyVerificationResult | null {
    if (!connectionId) return null;
    return this.blockedByConn[connectionId] ?? null;
  }

  /** True when remote writes MUST be blocked (disconnect, reconnect in progress, host mismatch/unverified, or pending recovery). */
  isRemoteWriteBlocked(
    connectionId: string | null | undefined,
    remotePath?: string | null,
  ): { blocked: boolean; reason: string | null } {
    if (!connectionId) return { blocked: false, reason: null };
    const hostBlock = this.blockedByConn[connectionId];
    if (hostBlock && hostBlock.blocked) {
      return { blocked: true, reason: hostBlock.reason };
    }
    if (this.reconnectingByConn[connectionId]) {
      return {
        blocked: true,
        reason: 'SSH reconnect verification and draft comparison are in progress. Remote writes are blocked until you review and approve.',
      };
    }
    if (this.isConnectionDisconnected(connectionId)) {
      return {
        blocked: true,
        reason: 'SSH connection dropped. Reconnect, verify host identity, and review recovered drafts before writing to the remote host.',
      };
    }
    const pending = remotePath
      ? this.plans.find((p) => p.draft.connectionId === connectionId && p.draft.remotePath === remotePath)
      : this.plans.find((p) => p.draft.connectionId === connectionId);
    if (pending) {
      return {
        blocked: true,
        reason: pending.hostVerification.blocked
          ? pending.hostVerification.reason
          : 'Review and merge your recovered remote draft before overwriting the remote file.',
      };
    }
    const drafts = listRemoteDraftsForConnection(connectionId, ideWebStorage());
    const pendingDraft = drafts.find(
      (d) =>
        (d.status === 'awaiting_reconnect' || d.status === 'reconciling' || d.status === 'host_mismatch_blocked')
        && (!remotePath || d.remotePath === remotePath),
    );
    if (pendingDraft) {
      return {
        blocked: true,
        reason: 'Recovered remote draft awaits reconnect verification and review before writing to the remote host.',
      };
    }
    return { blocked: false, reason: null };
  }

  /**
   * Reconnect workflow:
   *  1. Bind the entire reconnect session to the initiating connection, root, and generation.
   *  2. Verify observed host identity FIRST against the pre-disconnect pin.
   *  3. Fetch current remote content + SHA-256 for every awaiting draft, rejecting obsolete
   *     replies if the user switched host/root or another reconnect superseded this one.
   *  4. Build 3-way recovery plans bound to exact target, tab identity, and draft revision.
   */
  async reconcileOnReconnect(
    host: RemoteRecoveryIdeHost,
    observedHostKeyFingerprint: string | null | undefined,
    fetchRemoteFile?: (remotePath: string) => Promise<{ content: string; sha256: string }>,
  ): Promise<RemoteRecoveryPlan[]> {
    const startConnId = host.target.kind === 'ssh' ? host.target.connection_id : null;
    if (!startConnId) return [];
    const startRoot = host.target.root;
    const startTargetKey = ideTargetKey(host.target);
    const myGen = ++this.generation;
    const isStillCurrent = (): boolean => (
      this.generation === myGen
      && host.target.kind === 'ssh'
      && host.target.connection_id === startConnId
      && host.target.root === startRoot
      && ideTargetKey(host.target) === startTargetKey
    );

    const drafts = listRemoteDraftsForConnection(startConnId, ideWebStorage());
    if (drafts.length === 0) {
      if (isStillCurrent()) this.clearDisconnected(startConnId);
      return [];
    }

    const tabByPath = new Map<string, IdeOpenTab | null>(
      drafts.map((d) => [d.remotePath, host.tabs.find((t) => t.path === d.remotePath) ?? null]),
    );

    this.reconciling = true;
    this.beginReconnect(startConnId);
    this.lastError = null;
    try {
      const expectedFp = this.pinnedFingerprintFor(startConnId) || drafts[0].hostKeyFingerprint;
      const hostCheck = this.recordHostVerification(startConnId, expectedFp, observedHostKeyFingerprint);

      const reader =
        fetchRemoteFile ??
        (async (remotePath: string): Promise<{ content: string; sha256: string }> => {
          const resp = await api.get<IdeFileReadResp>(
            `/ide/fs/file?${host.targetQuery({ path: remotePath })}`,
          );
          return { content: normalizeEditorLf(resp.content), sha256: resp.sha256 };
        });

      const built: RemoteRecoveryPlan[] = [];
      const bindings = new Map<string, PlanSessionBinding>();
      for (let i = 0; i < drafts.length; i++) {
        if (!isStillCurrent()) return [];
        const draft = drafts[i];
        let remoteContent = draft.baseText;
        let remoteSha256 = draft.baseSha256;
        if (hostCheck.ok) {
          try {
            const latest = await reader(draft.remotePath);
            if (!isStillCurrent()) return [];
            remoteContent = latest.content;
            remoteSha256 = latest.sha256;
          } catch (e) {
            if (!isStillCurrent()) return [];
            this.lastError = loadErrorText(e);
            continue;
          }
        }
        if (!isStillCurrent()) return [];
        const curTab = host.tabs.find((t) => t.path === draft.remotePath) ?? null;
        if (curTab !== tabByPath.get(draft.remotePath)) continue;
        const plan = buildRemoteRecoveryPlan(draft, {
          observedHostKeyFingerprint,
          remoteContent,
          remoteSha256,
          hostEndpoint: this.endpointsByConn.get(startConnId) ?? draft.hostEndpoint,
        });
        built.push(plan);
        bindings.set(draft.key, {
          connectionId: startConnId,
          root: startRoot,
          targetKey: startTargetKey,
          generation: myGen,
          tabRef: curTab,
          draftUpdatedAt: draft.savedAt,
          draftUnsavedText: draft.unsavedLocalText,
          draftBaseSha256: draft.baseSha256,
          draftBaseText: draft.baseText,
        });
      }

      if (!isStillCurrent()) return [];

      if (built.length > 0) {
        this.plans = built;
        this.planBindings = bindings;
        this.activePlanIndex = 0;
        this.modalOpen = true;
      }
      if (hostCheck.ok && isStillCurrent()) this.clearDisconnected(startConnId);
      return built;
    } finally {
      if (this.generation === myGen) {
        this.reconciling = false;
        this.endReconnect(startConnId);
      }
    }
  }

  /**
   * Apply an explicit resolution choice to the exact verified open IDE tab.
   * Revalidates target (connection + root + session generation), tab identity, and
   * draft revision BEFORE mutating any buffer or clearing any journal!
   */
  applyPlanResolution(
    host: RemoteRecoveryIdeHost,
    plan: RemoteRecoveryPlan,
    action: RemoteRecoveryAction,
    resolvedText?: string,
  ): RemoteRecoveryResolution {
    if (action === 'cancel_keep_local') {
      const res = resolveRemoteRecoveryPlan(plan, action, {
        resolvedText,
        storage: ideWebStorage(),
      });
      this.modalOpen = false;
      return res;
    }

    const binding = this.planBindings.get(plan.draft.key);
    const currentKey = ideTargetKey(host.target);
    if (
      host.target.kind !== 'ssh'
      || host.target.connection_id !== plan.draft.connectionId
      || (binding && (
        host.target.root !== binding.root
        || currentKey !== binding.targetKey
        || binding.generation !== this.generation
      ))
    ) {
      throw new Error(
        'Active SSH target changed — refusing to apply a recovery plan from another host or root. Local journal preserved.',
      );
    }

    let tab = host.tabs.find((t) => t.path === plan.draft.remotePath) ?? null;
    if (binding?.tabRef && tab !== binding.tabRef) {
      throw new Error(
        'Target tab changed while reviewing recovery — local journal preserved. Reopen recovery to review the latest tab.',
      );
    }

    const liveDraft = listRemoteDraftsForConnection(plan.draft.connectionId, ideWebStorage())
      .find((d) => d.key === plan.draft.key) ?? null;
    if (
      !liveDraft
      || (binding && (
        liveDraft.savedAt !== binding.draftUpdatedAt
        || liveDraft.unsavedLocalText !== binding.draftUnsavedText
        || liveDraft.baseSha256 !== binding.draftBaseSha256
      ))
    ) {
      throw new Error(
        'Journaled draft changed while reviewing recovery — local journal preserved. Reopen recovery to inspect the latest edits.',
      );
    }

    if (tab) {
      if (tab.loading || tab.error || tab.readOnly || tab.truncated) {
        throw new Error(
          'Target editor tab is not editable yet — local journal preserved. Wait for it to load and retry recovery.',
        );
      }
      const liveBuf = host.getBuffer(tab.path);
      if (binding?.tabRef) {
        if (
          liveBuf !== binding.draftUnsavedText
          || tab.savedContent !== plan.draft.baseText
          || (tab.sha256 ?? '') !== plan.draft.baseSha256
        ) {
          throw new Error(
            'Editor buffer or base revision changed while reviewing recovery — local journal preserved so newer edits are never overwritten.',
          );
        }
      } else {
        // Tab was opened after target reset while reviewing recovery: refuse if it has unreviewed edits.
        const isCleanOrKnown =
          liveBuf === tab.savedContent
          || liveBuf === plan.remoteContent
          || liveBuf === plan.draft.baseText
          || liveBuf === plan.draft.unsavedLocalText;
        if (!isCleanOrKnown) {
          throw new Error(
            'Target tab has unreviewed local edits — local journal preserved so newer edits are never overwritten.',
          );
        }
      }
    }

    const res = resolveRemoteRecoveryPlan(plan, action, {
      resolvedText,
      storage: ideWebStorage(),
    });

    if (!tab) {
      const restored: IdeOpenTab = {
        path: plan.draft.remotePath,
        historyKey: `${plan.draft.remotePath}?\0ssh:${plan.draft.connectionId}`,
        name: ideBasename(plan.draft.remotePath),
        content: res.editorContent,
        savedContent: res.nextSavedContent,
        dirty: res.dirty,
        eol: plan.draft.eol,
        sha256: res.nextSha256,
        language: detectIdeLanguage(plan.draft.remotePath),
        readOnly: false,
        truncated: false,
        loading: false,
        error: null,
        preview: false,
        pinned: false,
        external: false,
      };
      host.tabs = [...host.tabs, restored];
      tab = host.tabs.find((t) => t.path === plan.draft.remotePath) ?? null;
    }

    if (!tab || tab.readOnly || tab.loading || tab.error || tab.truncated) {
      throw new Error(
        'Couldn’t open an editable tab for the recovered buffer — recovery plan kept so no edits are lost.',
      );
    }

    tab.savedContent = res.nextSavedContent;
    tab.sha256 = res.nextSha256;
    tab.content = res.editorContent;
    tab.dirty = res.dirty;
    if ('activePath' in host) {
      try { host.activePath = tab.path; } catch { /* readonly getter on some test doubles */ }
    }
    host.replaceBufferContent(tab.path, res.editorContent);
    if (res.dirty) host.updateBuffer(tab.path, res.editorContent);

    if (tab.content !== res.editorContent && host.getBuffer(tab.path) !== res.editorContent) {
      throw new Error(
        'Resolved buffer could not be loaded into the editor tab — recovery plan kept so no edits are lost.',
      );
    }

    if (res.clearJournal) {
      removeRemoteDraftSnapshot(plan.draft.key, ideWebStorage());
    }
    if (res.backup) {
      this.backups = readRemoteBackups(ideWebStorage());
      toasts.info('Adopted remote version and saved a local backup copy', plan.draft.remotePath);
    } else if (action === 'merge_clean') {
      toasts.info('Merged local and remote edits in buffer — save when ready to upload', plan.draft.remotePath);
    } else if (action === 'keep_resolved') {
      toasts.info('Loaded resolved buffer — save when ready to upload', plan.draft.remotePath);
    }

    this.planBindings.delete(plan.draft.key);
    this.plans = this.plans.filter((p) => p.draft.key !== plan.draft.key);
    if (this.activePlanIndex >= this.plans.length) {
      this.activePlanIndex = Math.max(0, this.plans.length - 1);
    }
    if (this.plans.length === 0) this.modalOpen = false;
    return res;
  }

  openModalForPlan(remotePath?: string): void {
    if (this.plans.length === 0) return;
    if (remotePath) {
      const idx = this.plans.findIndex((p) => p.draft.remotePath === remotePath);
      if (idx >= 0) this.activePlanIndex = idx;
    }
    this.modalOpen = true;
  }

  closeModal(): void {
    this.modalOpen = false;
  }

  clearDisconnected(connectionId: string): void {
    if (connectionId in this.disconnectedAtByConn) {
      const next = { ...this.disconnectedAtByConn };
      delete next[connectionId];
      this.disconnectedAtByConn = next;
    }
  }
}

export const ideRemoteRecovery = new IdeRemoteRecoveryController();
