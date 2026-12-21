<script lang="ts">
  // Self-improvement governance review panel (OT-33.18 .. OT-33.21):
  //   - Per-hunk selective approval for pending skill/memory proposals
  //   - Motivating session provenance for memory rewrites
  //   - Previously rejected suggestion suppression history
  //   - Private project exclusion list for improvement sampling
  import { onDestroy, untrack } from 'svelte';
  import { api } from '../../lib/api/client';
  import type { ImprovementEdit } from '../../lib/api/types';
  import Badge from '../../lib/components/Badge.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import {
    canApproveHunkPlan,
    loadAuthoritativeHunkPlan,
    normalizeProvenanceResponse,
    type HunkReviewPlan,
    type ImprovementPrivacyConfig,
    type MemoryRewriteProvenance,
    type RejectedSuggestionEntry,
    type ThreadOptInEntry,
  } from './improvementReview';

  interface Props {
    wsId: string;
    skillName: string;
  }
  let { wsId, skillName }: Props = $props();

  let loading = $state(false);
  let loadErr = $state<string | null>(null);
  let pendingEdits = $state.raw<ImprovementEdit[]>([]);
  let hunkPlansByEdit = $state.raw<Record<string, HunkReviewPlan>>({});
  let hunkPlanErrorsByEdit = $state.raw<Record<string, string>>({});
  let rejectedMemory = $state.raw<RejectedSuggestionEntry[]>([]);
  let privacy = $state<ImprovementPrivacyConfig>({ private_project: false, excluded_projects: [] });
  let threadsOptIn = $state.raw<ThreadOptInEntry[]>([]);
  let selectedHunks = $state<Record<string, Set<string>>>({});
  let provenanceByEdit = $state.raw<Record<string, MemoryRewriteProvenance>>({});
  let newExcludedProject = $state('');
  let busyEditId = $state<string | null>(null);
  let savingPrivacy = $state(false);
  let savingThreadId = $state<string | null>(null);

  let seq = 0;
  let disposed = false;
  onDestroy(() => {
    disposed = true;
    seq++;
  });

  async function loadAll(workspace: string): Promise<void> {
    if (!workspace) return;
    const my = ++seq;
    loading = true;
    loadErr = null;
    try {
      const [edits, rejected, priv, threadList] = await Promise.all([
        api.get<ImprovementEdit[]>(`/workspaces/${encodeURIComponent(workspace)}/improvement/edits?status=pending`),
        api.get<RejectedSuggestionEntry[]>(`/workspaces/${encodeURIComponent(workspace)}/improvement/rejected-memory`),
        api.get<ImprovementPrivacyConfig>(`/workspaces/${encodeURIComponent(workspace)}/self-improvement/privacy`),
        api
          .get<ThreadOptInEntry[]>(`/workspaces/${encodeURIComponent(workspace)}/self-improvement/threads`)
          .catch(() => [] as ThreadOptInEntry[]),
      ]);
      if (disposed || my !== seq) return;
      const filtered = edits.filter((e) => e.target_ref === skillName || e.target === 'memory');
      // Fetch authoritative server hunk plans so selective approval is ALWAYS
      // bound to the server's exact hunk breakdown + plan_sha256 (OT-33.18).
      // Never synthesize an unsigned client fallback when GET /hunks fails.
      const planResults = await Promise.all(
        filtered.map(async (e) => {
          const res = await loadAuthoritativeHunkPlan(() =>
            api.get<HunkReviewPlan>(`/improvement/edits/${encodeURIComponent(e.id)}/hunks`),
          );
          return { id: e.id, plan: res.plan, error: res.error } as const;
        }),
      );
      if (disposed || my !== seq) return;
      const plansMap: Record<string, HunkReviewPlan> = {};
      const planErrors: Record<string, string> = {};
      const initSel: Record<string, Set<string>> = {};
      for (const r of planResults) {
        if (r.plan) {
          plansMap[r.id] = r.plan;
          initSel[r.id] = new Set(r.plan.hunks.map((h) => h.id));
        } else {
          planErrors[r.id] = r.error ?? 'Failed to load authoritative hunk plan.';
          initSel[r.id] = new Set();
        }
      }
      pendingEdits = filtered;
      hunkPlansByEdit = plansMap;
      hunkPlanErrorsByEdit = planErrors;
      rejectedMemory = rejected;
      privacy = priv;
      threadsOptIn = threadList;
      selectedHunks = initSel;
    } catch (e) {
      if (!disposed && my === seq) loadErr = loadErrorText(e);
    } finally {
      if (!disposed && my === seq) loading = false;
    }
  }

  $effect(() => {
    const key = `${wsId}:${skillName}`;
    void key;
    untrack(() => {
      if (wsId) void loadAll(wsId);
    });
  });

  function toggleHunk(editId: string, hunkId: string): void {
    const cur = new Set(selectedHunks[editId] ?? []);
    if (cur.has(hunkId)) cur.delete(hunkId);
    else cur.add(hunkId);
    selectedHunks = { ...selectedHunks, [editId]: cur };
  }

  async function reloadHunkPlan(editId: string): Promise<void> {
    const res = await loadAuthoritativeHunkPlan(() =>
      api.get<HunkReviewPlan>(`/improvement/edits/${encodeURIComponent(editId)}/hunks`),
    );
    if (disposed) return;
    if (!res.plan) {
      hunkPlanErrorsByEdit = {
        ...hunkPlanErrorsByEdit,
        [editId]: res.error ?? 'Failed to load authoritative hunk plan.',
      };
      return;
    }
    const nextErrs = { ...hunkPlanErrorsByEdit };
    delete nextErrs[editId];
    hunkPlanErrorsByEdit = nextErrs;
    hunkPlansByEdit = { ...hunkPlansByEdit, [editId]: res.plan };
    selectedHunks = { ...selectedHunks, [editId]: new Set(res.plan.hunks.map((h) => h.id)) };
  }

  async function approveSelected(edit: ImprovementEdit): Promise<void> {
    const chosen = [...(selectedHunks[edit.id] ?? [])];
    const plan = hunkPlansByEdit[edit.id];
    if (chosen.length === 0 || busyEditId || !canApproveHunkPlan(plan) || !plan?.plan_sha256) return;
    busyEditId = edit.id;
    try {
      await api.post(`/improvement/edits/${encodeURIComponent(edit.id)}/approve-hunks`, {
        approved_hunk_ids: chosen,
        plan_sha256: plan.plan_sha256,
      });
      toasts.success('Approved selected instruction edits', `${plural(chosen.length, 'edit')} applied to ${edit.target_ref}`);
      void loadAll(wsId);
    } catch (e) {
      toastError('Couldn’t apply selected instruction edits', e);
    } finally {
      if (!disposed) busyEditId = null;
    }
  }

  async function toggleThreadOptIn(thread: ThreadOptInEntry, nextOptIn: boolean): Promise<void> {
    if (!wsId || savingThreadId || thread.private) return;
    savingThreadId = thread.id;
    try {
      const updated = await api.put<ThreadOptInEntry>(
        `/workspaces/${encodeURIComponent(wsId)}/self-improvement/threads/${encodeURIComponent(thread.id)}/opt-in`,
        { opted_in: nextOptIn },
      );
      if (!disposed) {
        threadsOptIn = threadsOptIn.map((t) => (t.id === updated.id ? updated : t));
        toasts.success(
          updated.opted_in ? 'Thread opted into self-improvement' : 'Thread opted out of self-improvement',
          updated.title || updated.id,
        );
      }
    } catch (e) {
      toastError('Couldn’t update thread opt-in', e);
    } finally {
      if (!disposed) savingThreadId = null;
    }
  }

  async function rejectEdit(edit: ImprovementEdit): Promise<void> {
    if (busyEditId) return;
    busyEditId = edit.id;
    try {
      await api.post(`/improvement/edits/${encodeURIComponent(edit.id)}/reject`, {});
      toasts.info('Suggestion rejected', 'Recorded in rejection memory to prevent repetition.');
      void loadAll(wsId);
    } catch (e) {
      toastError('Couldn’t reject suggestion', e);
    } finally {
      if (!disposed) busyEditId = null;
    }
  }

  async function loadProvenance(editId: string): Promise<void> {
    if (provenanceByEdit[editId]) return;
    try {
      const prov = await api.get<MemoryRewriteProvenance>(
        `/improvement/edits/${encodeURIComponent(editId)}/provenance`,
      );
      if (!disposed) provenanceByEdit = { ...provenanceByEdit, [editId]: prov };
    } catch (e) {
      toastError('Couldn’t load motivating sessions', e);
    }
  }

  async function savePrivacy(next: ImprovementPrivacyConfig): Promise<void> {
    if (!wsId || savingPrivacy) return;
    savingPrivacy = true;
    try {
      const saved = await api.put<ImprovementPrivacyConfig>(
        `/workspaces/${encodeURIComponent(wsId)}/self-improvement/privacy`,
        next,
      );
      if (!disposed) {
        privacy = saved;
        toasts.success('Updated improvement privacy exclusions');
      }
    } catch (e) {
      toastError('Couldn’t update privacy exclusions', e);
    } finally {
      if (!disposed) savingPrivacy = false;
    }
  }

  function addExcludedProject(): void {
    const val = newExcludedProject.trim();
    if (!val) return;
    const nextList = privacy.excluded_projects.includes(val)
      ? privacy.excluded_projects
      : [...privacy.excluded_projects, val];
    newExcludedProject = '';
    void savePrivacy({ ...privacy, excluded_projects: nextList });
  }

  function removeExcludedProject(proj: string): void {
    const nextList = privacy.excluded_projects.filter((p) => p !== proj);
    void savePrivacy({ ...privacy, excluded_projects: nextList });
  }
</script>

<section class="irp card" data-testid="improvement-review-panel">
  <div class="irp-head">
    <h3>Self-improvement review &amp; privacy</h3>
    <Badge label={`${plural(pendingEdits.length, 'pending proposal')}`} />
  </div>

  {#if loading && pendingEdits.length === 0}
    <LoadState what="self-improvement proposals" loading />
  {:else if loadErr}
    <LoadState what="self-improvement proposals" error={loadErr} onretry={() => void loadAll(wsId)} />
  {:else if pendingEdits.length > 0}
    <div class="irp-edits">
      {#each pendingEdits as edit (edit.id)}
        {@const plan = hunkPlansByEdit[edit.id] ?? null}
        {@const planError = hunkPlanErrorsByEdit[edit.id] ?? null}
        {@const canApprove = canApproveHunkPlan(plan)}
        {@const chosenSet = selectedHunks[edit.id] ?? new Set()}
        <article class="irp-edit" data-testid="pending-edit-{edit.id}">
          <div class="irp-edit-head">
            <span class="mono">{edit.target_ref}</span>
            <Badge label={edit.target} />
            <span class="irp-dim">{edit.rationale}</span>
            <button type="button" class="btn small ghost" onclick={() => void loadProvenance(edit.id)}>
              Motivating sessions ({edit.evidence.length})
            </button>
          </div>

          {#if provenanceByEdit[edit.id]}
            {@const provView = normalizeProvenanceResponse(provenanceByEdit[edit.id])}
            <div class="irp-prov" data-testid="memory-provenance">
              {#if provView.items.length > 0}
                {#each provView.items as item (item.key)}
                  <Badge tone="info" label={item.label} />
                {/each}
              {:else if provView.unresolved.length === 0}
                <span class="irp-dim">No matching workspace sessions found for evidence IDs.</span>
              {/if}
              {#if provView.unresolved.length > 0}
                {#each provView.unresolved as refId (refId)}
                  <Badge tone="warn" label={`unresolved: ${refId}`} />
                {/each}
              {/if}
            </div>
          {/if}

          {#if plan && canApprove}
            <ul class="irp-hunks">
              {#each plan.hunks as hunk (hunk.id)}
                <li>
                  <label class="irp-hunk-row">
                    <input
                      type="checkbox"
                      checked={chosenSet.has(hunk.id)}
                      onchange={() => toggleHunk(edit.id, hunk.id)}
                    />
                    <span class="mono">{hunk.id}</span>
                    <span>{hunk.summary}</span>
                  </label>
                </li>
              {/each}
            </ul>
          {:else}
            <div class="irp-prov" data-testid="hunk-plan-error-{edit.id}">
              <Badge tone="bad" label="Hunk plan unavailable" />
              <span class="irp-dim">
                {planError ?? 'Waiting for authoritative server hunk plan before approval is enabled.'}
              </span>
              <button type="button" class="btn small ghost" onclick={() => void reloadHunkPlan(edit.id)}>
                Reload hunks
              </button>
            </div>
          {/if}

          <div class="irp-actions">
            <button
              type="button"
              class="btn small primary"
              data-testid="approve-hunks-{edit.id}"
              disabled={busyEditId === edit.id || !canApprove || chosenSet.size === 0}
              onclick={() => void approveSelected(edit)}
            >
              Approve {plural(chosenSet.size, 'selected edit')}
            </button>
            <button
              type="button"
              class="btn small ghost"
              disabled={busyEditId === edit.id}
              onclick={() => void rejectEdit(edit)}
            >
              Reject &amp; suppress
            </button>
          </div>
        </article>
      {/each}
    </div>
  {:else}
    <p class="irp-dim">No pending self-improvement proposals for this skill or workspace memory.</p>
  {/if}

  {#if rejectedMemory.length > 0}
    <div class="irp-block" data-testid="rejected-memory">
      <h4>Suppressed rejected suggestions ({rejectedMemory.length})</h4>
      <ul class="irp-list">
        {#each rejectedMemory.slice(0, 5) as rej (rej.fingerprint)}
          <li>
            <span class="mono">{rej.target_ref}</span>
            <span class="irp-dim">{rej.rationale_summary || 'Declined by reviewer'}</span>
          </li>
        {/each}
      </ul>
    </div>
  {/if}

  <div class="irp-block" data-testid="privacy-exclusions">
    <h4>Private project exclusions</h4>
    <label class="irp-check">
      <input
        type="checkbox"
        checked={privacy.private_project}
        disabled={savingPrivacy}
        onchange={(e) => void savePrivacy({ ...privacy, private_project: (e.currentTarget as HTMLInputElement).checked })}
      />
      Exclude this entire workspace as a private project
    </label>
    <form
      class="irp-add-row"
      onsubmit={(e) => {
        e.preventDefault();
        addExcludedProject();
      }}
    >
      <input
        dir="ltr"
        class="input"
        aria-label="Private project path or workspace ID to exclude"
        bind:value={newExcludedProject}
        placeholder="/path/to/private-project or project-name"
      />
      <button type="submit" class="btn small" disabled={savingPrivacy || !newExcludedProject.trim()}>
        Exclude
      </button>
    </form>
    {#if privacy.excluded_projects.length > 0}
      <div class="irp-prov">
        {#each privacy.excluded_projects as proj (proj)}
          <span class="irp-exc">
            <span class="mono">{proj}</span>
            <button
              type="button"
              class="icon-btn"
              aria-label="Remove excluded project {proj}"
              title="Remove excluded project {proj}"
              onclick={() => removeExcludedProject(proj)}
            >
              <Icon name="x" size={12} />
            </button>
          </span>
        {/each}
      </div>
    {/if}
  </div>

  {#if threadsOptIn.length > 0}
    <div class="irp-block" data-testid="thread-opt-in-controls">
      <h4>Structured threads opt-in</h4>
      <ul class="irp-list">
        {#each threadsOptIn as th (th.id)}
          <li>
            <label class="irp-check">
              <input
                type="checkbox"
                checked={th.opted_in}
                disabled={th.private || savingThreadId === th.id}
                onchange={(e) => void toggleThreadOptIn(th, (e.currentTarget as HTMLInputElement).checked)}
              />
              <span>{th.title || th.id}</span>
              <span class="mono irp-dim">({th.provider})</span>
              {#if th.private}
                <Badge tone="warn" label="private" />
              {/if}
            </label>
          </li>
        {/each}
      </ul>
    </div>
  {/if}
</section>

<style>
  .irp {
    margin-block-start: 16px;
    padding: 12px 14px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .irp-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
  }
  .irp h3 {
    margin: 0;
    font-size: var(--fs-m);
  }
  .irp h4 {
    margin: 0 0 6px;
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text-dim);
    text-transform: uppercase;
    letter-spacing: .06em;
  }
  .irp-edits {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .irp-edit {
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .irp-edit-head {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
  }
  .irp-hunks,
  .irp-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
    font-size: var(--fs-xs);
  }
  .irp-hunk-row,
  .irp-check {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-xs);
    cursor: pointer;
  }
  .irp-actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
  }
  .irp-block {
    border-block-start: 1px solid var(--border);
    padding-block-start: 8px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .irp-prov {
    display: flex;
    flex-wrap: wrap;
    gap: 6px;
    align-items: center;
  }
  .irp-add-row {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .irp-exc {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    padding: 2px 6px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    font-size: var(--fs-xs);
    background: var(--surface-2);
  }
  .irp-dim {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-dim);
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
