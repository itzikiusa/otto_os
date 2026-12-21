<script lang="ts">
  import type { Snippet } from 'svelte';
  import { trackLocalEdits, type EditState } from '../../lib/pwaEdits';
  import { announceShown } from '../../lib/announce.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { api, authedResponse, getToken } from '../../lib/api/client';
  import { phoneApi } from '../../lib/api/phone';
  import type { Session } from '../../lib/api/types';
  import type { PhoneTriageBundle, PhoneTriageDecision } from '../../lib/api/types/phone-operations';
  import { createRemoteActionGuard, machineIdentityHeaders, type MachineIdentity } from '../../lib/remoteComputer';
  import { formatMobileNotificationPreview } from '../../lib/phonePair';
  import { notificationPreviews } from '../../lib/stores/notificationPreviews.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import MobileApprovalCard from '../../lib/phone/MobileApprovalCard.svelte';
  import { createDesktopOpenDispatcher } from '../../lib/phone/lightModeFlow';
  import { createResumableUploadQueue, type ResumableUploadItem } from '../../lib/phone/uploadResumer';
  import { formatShareHostLabel } from './shareHelpers';
  import ShareToolbarControls from './ShareToolbarControls.svelte';

  interface Props {
    session: Session | null;
    sessionId: string;
    isViewer: boolean;
    lowDataScrollback: boolean;
    lowPower: boolean;
    onToggleLowData: () => void;
    children: Snippet;
  }
  let { session, sessionId, isViewer, lowDataScrollback, lowPower, onToggleLowData, children }: Props = $props();

  // The guest link never authorizes phone operations. Verify the separately
  // signed-in computer on demand and pin each write to that identity.
  const ownerToken = getToken();
  const hostOrigin = location.origin;
  const hostLabel = formatShareHostLabel(hostOrigin, null);
  const actionGuard = createRemoteActionGuard();
  const desktopOpenDispatcher = createDesktopOpenDispatcher(actionGuard);
  const uploadQueue = createResumableUploadQueue(actionGuard);
  let currentMachine = $state.raw<MachineIdentity | null>(null);
  let reconnectEpoch = $state(0);
  let openBusy = $state(false);

  function checkOwner(): void {
    if (!ownerToken || getToken() !== ownerToken) throw new Error('Sign in again before using phone actions.');
  }

  async function verifyMachine(): Promise<MachineIdentity> {
    checkOwner();
    const machine = await phoneApi.identity(hostOrigin);
    checkOwner();
    const result = actionGuard.onReconnect(machine);
    if (result.switched || actionGuard.requiresReselection) {
      reconnectEpoch++;
      throw new Error(actionGuard.mismatchWarning ?? 'The computer changed. Select the intended computer again.');
    }
    currentMachine = machine;
    return machine;
  }

  async function send<T>(path: string, body: unknown, headers: Record<string, string>, signal?: AbortSignal): Promise<T> {
    checkOwner();
    if (actionGuard.requiresReselection) throw new Error('The computer changed. Select the intended computer again.');
    const response = await authedResponse(path, {
      method: 'POST', headers, signal, contentType: 'application/json', body: JSON.stringify(body),
    });
    return response.json();
  }

  let triageOpen = $state(false);
  let triageLoading = $state(false);
  let triageError = $state('');
  let triageBundle = $state<PhoneTriageBundle | null>(null);
  let triageDrafts = $state<Record<string, string>>({});
  let triageBusyId = $state<string | null>(null);
  let triageNotice = $state('');
  let reconnectNotifPreview = $state<{ title: string; body: string; redacted: boolean } | null>(null);
  let reachabilityStatus = $state<string | null>(null);

  // Resumable upload state (OT-36.19).
  let uploadsOpen = $state(false);
  let uploadItems = $state<readonly ResumableUploadItem[]>([]);
  let uploadBusy = $state(false);
  let savedDrafts = $state<Record<string, string>>({});
  let draftSaving = $state<Record<string, boolean>>({});
  $effect(() => trackLocalEdits('Phone drafts and uploads', readPhoneWork));
  function readPhoneWork(): EditState {
    return {
      dirty: Object.entries(triageDrafts).some(([id, value]) => value !== (savedDrafts[id] ?? '')),
      saving: Object.values(draftSaving).some(Boolean),
      pending: openBusy || triageBusyId !== null || uploadBusy || uploadItems.some(item => item.status !== 'completed'),
    };
  }
  let uploadStatusNote = $state('');
  let desktopOpenNote = $state('');

  function syncUploads(): void {
    uploadItems = uploadQueue.items;
  }

  async function loadTriage(mode: 'compact' | 'full' = 'compact'): Promise<void> {
    if (triageLoading) return;
    triageLoading = true;
    triageError = '';
    try {
      const machine = await verifyMachine();
      const qs = mode === 'full' ? '?mode=full&include_history=true' : '?mode=compact&include_history=false';
      const bundle = await api.get<PhoneTriageBundle>(`/phone/triage${qs}`);
      checkOwner();
      if (bundle.decisions.some(dec => dec.machine_id !== machine.machineId)) {
        throw new Error('These approvals belong to a different computer. Select the original Mac.');
      }
      for (const dec of bundle.decisions) triageDrafts[dec.id] ??= '';
      triageBundle = bundle;
      // OT-36.21: sync server privacy flag & compute/use mobile notification preview
      // for the top pending decision respecting hide_prompt_text.
      const hidePrompt = typeof (bundle as { hide_prompt_text?: boolean }).hide_prompt_text === 'boolean'
        ? Boolean((bundle as { hide_prompt_text?: boolean }).hide_prompt_text)
        : notificationPreviews.hidden;
      if (bundle.decisions.length > 0) {
        const first = bundle.decisions[0] as PhoneTriageDecision & {
          notification_preview?: { title: string; body: string; redacted: boolean } | null;
        };
        reconnectNotifPreview = first.notification_preview
          ?? formatMobileNotificationPreview(
            machine.label || hostLabel,
            first.title,
            first.prompt,
            hidePrompt,
          );
      } else {
        reconnectNotifPreview = null;
      }
      reachabilityStatus = null;
    } catch (e) {
      triageError = loadErrorText(e);
    } finally {
      triageLoading = false;
    }
  }

  function toggleTriage(): void {
    triageOpen = !triageOpen;
    if (triageOpen) {
      uploadsOpen = false;
      void loadTriage('compact');
    }
  }

  function toggleUploads(): void {
    uploadsOpen = !uploadsOpen;
    if (uploadsOpen) {
      triageOpen = false;
      syncUploads();
    }
  }

  async function saveTriageDraft(dec: PhoneTriageDecision, text: string): Promise<void> {
    if (draftSaving[dec.id] || triageBusyId !== null) return;
    draftSaving[dec.id] = true;
    triageNotice = '';
    try {
      const machine = await verifyMachine();
      await send(`/phone/handoffs/${encodeURIComponent(dec.id)}/draft`, {
        surface: 'phone',
        text,
        base_revision: dec.revision,
      }, machineIdentityHeaders(machine));
      savedDrafts[dec.id] = text;
      triageNotice = 'Draft saved.';
    } catch (e) {
      triageNotice = `Draft still on this device. ${loadErrorText(e)}`;
    } finally {
      draftSaving[dec.id] = false;
    }
  }

  async function approveTriageDecision(
    dec: PhoneTriageDecision,
    payload: { idempotencyKey: string; note: string },
  ): Promise<void> {
    if (triageBusyId !== null || draftSaving[dec.id]) return;
    triageBusyId = dec.id;
    triageNotice = '';
    try {
      const machine = await verifyMachine();
      await actionGuard.dispatch(
        {
          id: `triage-approve:${payload.idempotencyKey}`,
          kind: 'api',
          target: machine,
          payload: { id: dec.id, revision: dec.revision },
        },
        async ({ headers, signal }) => {
          await send(`/phone/handoffs/${encodeURIComponent(dec.id)}/answer`, {
            surface: 'phone',
            text: payload.note.trim() || 'Approved on mobile',
            expected_revision: dec.revision,
            idempotency_key: payload.idempotencyKey,
          }, headers, signal);
        },
      );
      const remainingDrafts = { ...triageDrafts };
      delete remainingDrafts[dec.id];
      triageDrafts = remainingDrafts;
      triageNotice = `Approved “${dec.title}” on ${hostLabel}.`;
      delete savedDrafts[dec.id];
      await loadTriage(triageBundle?.mode ?? 'compact');
    } catch (e) {
      triageError = loadErrorText(e);
    } finally {
      triageBusyId = null;
    }
  }

  async function handleFileSelected(e: Event): Promise<void> {
    const input = e.currentTarget as HTMLInputElement | null;
    const file = input?.files?.[0];
    if (!file || isViewer || uploadBusy) return;
    uploadBusy = true;
    uploadStatusNote = '';
    try {
      if (file.size > 16 * 1024 * 1024) {
        uploadStatusNote = 'Choose a file no larger than 16 MiB.';
        return;
      }
      const machine = await verifyMachine();
      const bytes = new Uint8Array(await file.arrayBuffer());
      if (bytes.byteLength === 0) {
        uploadStatusNote = 'Choose a non-empty file to upload.';
        return;
      }
      const created = await send<{ upload_id: string; chunk_size: number }>('/phone/uploads', {
        file_name: file.name,
        total_bytes: bytes.byteLength,
        chunk_size: 65_536,
      }, machineIdentityHeaders(machine));
      uploadQueue.enqueue({
        id: created.upload_id,
        fileName: file.name,
        data: bytes,
        chunkSize: created.chunk_size,
        target: machine,
      });
      syncUploads();
      await pumpUpload(created.upload_id);
    } catch (err) {
      uploadStatusNote = loadErrorText(err);
    } finally {
      uploadBusy = false;
      if (input) input.value = '';
    }
  }

  async function pumpUpload(uploadId: string): Promise<void> {
    uploadBusy = true;
    uploadStatusNote = '';
    try {
      if (isViewer) return;
      const machine = await verifyMachine();
      const upload = uploadQueue.items.find(u => u.id === uploadId);
      if (upload?.status === 'paused_network_switch') {
        await send(`/phone/uploads/${encodeURIComponent(uploadId)}/resume`, {
          network_switched: upload.networkSwitches > 0,
        }, machineIdentityHeaders(machine));
      }
      for (let guardStep = 0; guardStep < 512; guardStep++) {
        const cur = uploadQueue.items.find((u) => u.id === uploadId);
        if (isViewer || !cur || cur.status === 'completed') break;
        const updated = await uploadQueue.resumeNextChunk(uploadId, async (req) => {
          const resp = await send<{ uploaded_bytes: number; sha256?: string | null }>(
            `/phone/uploads/${encodeURIComponent(req.uploadId)}/chunk`,
            {
              offset: req.offset,
              chunk_bytes: req.chunkBytes,
              data_b64: req.dataB64 ?? '',
            }, req.headers, req.signal,
          );
          return { ackedOffset: resp.uploaded_bytes, sha256: resp.sha256 ?? null };
        });
        syncUploads();
        if (updated.status === 'completed') {
          uploadStatusNote = `Uploaded ${updated.fileName} (${updated.totalBytes} bytes${updated.sha256 ? ` · SHA-256 ${updated.sha256.slice(0, 12)}` : ''}).`;
          break;
        }
        if (updated.status !== 'queued') {
          uploadStatusNote = updated.lastError ?? 'Upload paused — tap Resume once reconnected.';
          break;
        }
      }
    } catch (e) {
      uploadStatusNote = loadErrorText(e);
    } finally {
      uploadBusy = false;
      syncUploads();
    }
  }

  async function openSessionOnMac(): Promise<void> {
    if (openBusy) return;
    openBusy = true;
    desktopOpenNote = '';
    try {
      const machine = await verifyMachine();
      const workspaceId = session?.workspace_id;
      if (!workspaceId) throw new Error('Select a workspace before opening this session on your Mac.');
      const result = await desktopOpenDispatcher.openOnMac(
        { machine, workspaceId, route: `agents/${sessionId}`, idempotencyKey: `share-open-${sessionId}-${workspaceId}` },
        async ({ body, headers, signal }) => { await send('/phone/open-on-mac', body, headers, signal); },
      );
      desktopOpenNote = result.dispatched ? `Queued on ${hostLabel}.` : result.blockedReason ?? 'Couldn’t open on Mac.';
    } catch (e) {
      desktopOpenNote = loadErrorText(e);
    } finally {
      openBusy = false;
    }
  }

  $effect(() => {
    const onOffline = (): void => {
      reconnectEpoch += 1;
      uploadQueue.handleNetworkSwitch('Connection dropped — upload paused at last confirmed byte offset.');
      syncUploads();
      if (ownerToken) {
        void api.bg.get<{ kind?: string; title?: string; explanation?: string }>(`/phone/reachability?peer=${encodeURIComponent(hostLabel)}`)
          .then((r) => {
            if (r?.explanation) reachabilityStatus = r.title ? `${r.title} — ${r.explanation}` : r.explanation;
          })
          .catch(() => {
            reachabilityStatus = null;
          });
      }
    };
    const onOnline = (): void => {
      reconnectEpoch += 1;
      syncUploads();
      if (currentMachine) {
        void verifyMachine()
          .then(() => {
            if (ownerToken) void loadTriage(triageBundle?.mode ?? 'compact');
          })
          .catch(e => { desktopOpenNote = loadErrorText(e); });
      }
    };
    window.addEventListener('offline', onOffline);
    window.addEventListener('online', onOnline);
    return () => {
      window.removeEventListener('offline', onOffline);
      window.removeEventListener('online', onOnline);
    };
  });
</script>

<header class="share-header">
  {@render children()}
  {#if session}
    <ShareToolbarControls
      {hostLabel}
      canType={!isViewer}
      {lowDataScrollback}
      {lowPower}
      {triageOpen}
      pendingTriageCount={triageBundle?.decisions.length ?? 0}
      {uploadsOpen}
      pendingUploadCount={uploadItems.filter((u) => u.status !== 'completed').length}
      {onToggleLowData}
      onToggleTriage={ownerToken ? toggleTriage : undefined}
      onToggleUploads={ownerToken ? toggleUploads : undefined}
      onOpenOnMac={ownerToken ? openSessionOnMac : undefined}
    />
  {/if}
</header>

{#if desktopOpenNote}
  <div class="share-notice" use:announceShown={desktopOpenNote}>
    <span>{desktopOpenNote}</span>
    <button type="button" class="btn small ghost" onclick={() => (desktopOpenNote = '')}>Dismiss</button>
  </div>
{/if}

{#if reachabilityStatus}
  <div class="share-notice" use:announceShown={reachabilityStatus}>
    <span>{reachabilityStatus}</span>
    <button type="button" class="btn small ghost" onclick={() => (reachabilityStatus = null)}>Dismiss</button>
  </div>
{/if}

{#if reconnectNotifPreview && !triageOpen}
  <div class="share-notice" data-testid="mobile-notif-preview" use:announceShown={`${reconnectNotifPreview.title}: ${reconnectNotifPreview.body}`}>
    <span><strong>{reconnectNotifPreview.title}</strong> — {reconnectNotifPreview.body}</span>
    <button type="button" class="btn small ghost" onclick={() => { reconnectNotifPreview = null; toggleTriage(); }}>Review</button>
  </div>
{/if}

{#if triageOpen}
  <section class="share-drawer" aria-label="Pending mobile triage approvals">
    <div class="share-drawer-head">
      <strong>Pending approvals ({triageBundle?.mode ?? 'compact'})</strong>
      {#if triageBundle}
        <span class="share-drawer-meta">
          {Math.round(triageBundle.transferred_bytes / 1024)} KB / {Math.round(triageBundle.budget_bytes / 1024)} KB
        </span>
      {/if}
      {#if triageBundle?.can_load_full_details}
        <button type="button" class="btn small ghost" onclick={() => void loadTriage('full')}>Load full details</button>
      {/if}
      <button type="button" class="btn small ghost" onclick={() => (triageOpen = false)}>Close</button>
    </div>
    {#if triageNotice}
      <p class="share-drawer-note" use:announceShown={triageNotice}>{triageNotice}</p>
    {/if}
    {#if triageLoading || triageError}
      <LoadState what="pending decisions" loading={triageLoading} error={triageError} empty
        onretry={() => void loadTriage(triageBundle?.mode ?? 'compact')} />
    {:else if !currentMachine || !triageBundle || triageBundle.decisions.length === 0}
      <p class="share-drawer-note">No pending mobile approvals right now.</p>
    {:else}
      <div class="share-drawer-list">
        {#each triageBundle.decisions as dec (dec.id)}
          <MobileApprovalCard
            title={dec.title}
            prompt={dec.prompt}
            diff={dec.required_evidence.map((ev) => ev.excerpt).join('\n\n')}
            machine={currentMachine}
            idempotencyKey={`${dec.id}:${dec.revision}`}
            bind:draft={triageDrafts[dec.id]}
            disabled={triageBusyId !== null || draftSaving[dec.id]}
            {reconnectEpoch}
            triageSummary={triageBundle.deferred_bytes > 0
              ? `${Math.round(triageBundle.deferred_bytes / 1024)} KB deferred in compact triage`
              : null}
            onSaveDraft={(note) => void saveTriageDraft(dec, note)}
            onLoadFullDetails={triageBundle.can_load_full_details ? () => void loadTriage('full') : undefined}
            onapprove={(payload) => void approveTriageDecision(dec, payload)}
          />
        {/each}
      </div>
    {/if}
  </section>
{/if}

{#if uploadsOpen && !isViewer}
  <section class="share-drawer" aria-label="Resumable mobile uploads">
    <div class="share-drawer-head">
      <strong>Resumable uploads</strong>
      <label class="btn small primary share-file-label">
        <input type="file" class="sr-only" disabled={uploadBusy} onchange={handleFileSelected} />
        <span>Choose file</span>
      </label>
      <button type="button" class="btn small ghost" onclick={() => (uploadsOpen = false)}>Close</button>
    </div>
    {#if uploadStatusNote}
      <p class="share-drawer-note" use:announceShown={uploadStatusNote}>{uploadStatusNote}</p>
    {/if}
    {#if uploadItems.length === 0}
      <p class="share-drawer-note">Uploads resume from the exact last confirmed byte offset if your phone switches between Wi-Fi and cellular.</p>
    {:else}
      <ul class="share-upload-list">
        {#each uploadItems as item (item.id)}
          <li class="share-upload-row">
            <div class="share-upload-info">
              <span class="mono" dir="ltr">{item.fileName}</span>
              <span class="share-drawer-meta">
                {item.uploadedBytes} / {item.totalBytes} B ({uploadQueue.progressPercent(item.id)}%) · {item.status}
              </span>
            </div>
            {#if item.status !== 'completed'}
              <button type="button" class="btn small" disabled={uploadBusy} onclick={() => void pumpUpload(item.id)}>
                Resume
              </button>
            {/if}
          </li>
        {/each}
      </ul>
    {/if}
  </section>
{/if}

<style>
  /* Slim header — wraps cleanly on 320px phones (OT-36.10). */
  .share-header {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3);
    background: var(--surface);
    border-block-end: 1px solid var(--border);
    min-block-size: 36px;
  }
  .share-notice {
    flex-shrink: 0;
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    padding-block: var(--sp-2);
    padding-inline: var(--sp-3);
    background: var(--info-soft);
    color: var(--text);
    border-block-end: 1px solid var(--border);
    font-size: var(--fs-xs);
  }
  .share-drawer {
    flex-shrink: 0;
    max-block-size: 52vh;
    overflow-y: auto;
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
    padding: var(--sp-3);
    background: var(--surface-2);
    border-block-end: 1px solid var(--border);
  }
  .share-drawer-head {
    display: flex;
    align-items: center;
    gap: var(--sp-2);
    flex-wrap: wrap;
    font-size: var(--fs-s);
    color: var(--text);
  }
  .share-drawer-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .share-drawer-note {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
    line-height: 1.4;
  }
  .share-drawer-list {
    display: flex;
    flex-direction: column;
    gap: var(--sp-3);
  }
  .share-file-label {
    cursor: pointer;
  }
  .share-upload-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--sp-2);
  }
  .share-upload-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--sp-2);
    padding: var(--sp-2) var(--sp-3);
    border-radius: var(--radius-s);
    border: 1px solid var(--separator);
    background: var(--surface);
  }
  .share-upload-info {
    display: flex;
    flex-direction: column;
    gap: var(--sp-1);
    min-inline-size: 0;
    font-size: var(--fs-xs);
  }
</style>
