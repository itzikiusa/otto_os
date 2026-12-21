<script lang="ts">
  // Versioned backup list + one-click rollback with affected run discovery
  // for shared Library skills (OT-33.02).
  import { onDestroy, untrack } from 'svelte';
  import { api } from '../../lib/api/client';
  import { confirmer } from '../../lib/confirm.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toasts } from '../../lib/toast.svelte';
  import { toastError } from '../../lib/toastError';
  import { loadErrorText } from '../../lib/loadError';
  import { plural } from '../../lib/plural';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Icon from '../../lib/components/Icon.svelte';

  export interface SkillBackupRecord {
    id: string;
    skill_name: string;
    semver: string;
    content_sha256: string;
    tree_sha256?: string | null;
    created_at: string;
    created_epoch_secs: number;
    reason: string;
    verified: boolean;
    source_eval_id?: string | null;
    description?: string;
  }

  export interface SkillBackupsResp {
    skill_name: string;
    current_semver?: string | null;
    current_sha256?: string | null;
    backups: SkillBackupRecord[];
  }

  export interface AffectedRun {
    kind: string;
    id: string;
    workspace_id: string;
    status: string;
    state: 'active' | 'completed' | string;
    title: string;
    matched_by: string;
    turn_ids?: string[];
    timestamp: string;
  }

  export interface RollbackResult {
    skill_name: string;
    withdrawn_semver: string;
    withdrawn_sha256: string;
    withdrawn_since_epoch: number;
    withdrawn_since_rfc3339: string;
    withdrawn_backup_id?: string | null;
    restored_backup_id: string;
    restored_semver: string;
    restored_sha256: string;
    affected_runs: AffectedRun[];
    active_affected_count: number;
    completed_affected_count: number;
  }

  interface Props {
    skillName: string;
    onrestored?: () => void;
  }
  let { skillName, onrestored }: Props = $props();

  let data = $state.raw<SkillBackupsResp | null>(null);
  let loading = $state(false);
  let loadError = $state<string | null>(null);
  let rollingBackId = $state<string | null>(null);
  let lastRollback = $state.raw<RollbackResult | null>(null);

  let gen = 0;
  let disposed = false;
  onDestroy(() => {
    disposed = true;
    gen++;
  });

  async function load(name: string): Promise<void> {
    const my = ++gen;
    loading = true;
    loadError = null;
    try {
      const resp = await api.get<SkillBackupsResp>(
        `/library/skills/${encodeURIComponent(name)}/backups`,
      );
      if (disposed || my !== gen) return;
      data = resp;
    } catch (e) {
      if (disposed || my !== gen) return;
      loadError = loadErrorText(e);
    } finally {
      if (!disposed && my === gen) loading = false;
    }
  }

  $effect(() => {
    const name = skillName;
    untrack(() => {
      lastRollback = null;
      if (name) void load(name);
    });
  });

  async function restore(backup: SkillBackupRecord): Promise<void> {
    if (!auth.isRoot || rollingBackId) return;
    const currentVer = data?.current_semver ? `v${data.current_semver}` : 'the current revision';
    const ok = await confirmer.ask(
      `Roll back ${skillName} from ${currentVer} to v${backup.semver}? The withdrawn revision is backed up first, provider copies are updated, and affected active and completed runs are reported.`,
      {
        title: `Roll back ${skillName}?`,
        confirmLabel: `Restore v${backup.semver}`,
        danger: true,
      },
    );
    if (!ok || disposed) return;
    rollingBackId = backup.id;
    try {
      const res = await api.post<RollbackResult>(
        `/library/skills/${encodeURIComponent(skillName)}/rollback`,
        { backup_id: backup.id },
      );
      if (disposed) return;
      lastRollback = res;
      toasts.success(
        `Restored ${skillName} v${res.restored_semver}`,
        `Withdrew v${res.withdrawn_semver} · ${res.active_affected_count} active, ${res.completed_affected_count} completed affected run(s).`,
      );
      void load(skillName);
      onrestored?.();
    } catch (e) {
      toastError(`Couldn’t roll back ${skillName}`, e);
    } finally {
      if (!disposed) rollingBackId = null;
    }
  }

  function formatShortDate(iso: string): string {
    const d = new Date(iso);
    if (Number.isNaN(d.getTime())) return iso;
    return d.toLocaleString(undefined, {
      month: 'short',
      day: 'numeric',
      hour: '2-digit',
      minute: '2-digit',
    });
  }

  function isConfirmedAffectedMatch(matchedBy: string): boolean {
    return (
      matchedBy === 'content_hash' ||
      matchedBy === 'confirmed_skill_trail' ||
      matchedBy === 'confirmed_turn_tool'
    );
  }
</script>

<div class="backups" data-testid="skill-backups-panel">
  <div class="b-head">
    <span class="section-title">Revisions &amp; rollback</span>
    {#if data?.current_semver}
      <span class="chip mono">v{data.current_semver}</span>
    {/if}
  </div>

  {#if loading && !data}
    <LoadState what="revision history" loading />
  {:else if loadError}
    <p class="err small">{loadError}</p>
  {:else if data && data.backups.length === 0}
    <p class="dim small">No prior backups recorded yet.</p>
  {:else if data}
    <ul class="b-list">
      {#each data.backups as bak (bak.id)}
        <li class="b-row">
          <div class="b-info">
            <span class="mono b-ver">v{bak.semver}</span>
            <span class="b-tag" class:verified={bak.verified} class:withdrawn={!bak.verified}>
              {bak.verified ? 'verified' : 'withdrawn'}
            </span>
            <span class="dim b-meta">{bak.reason.replace(/_/g, ' ')} · {formatShortDate(bak.created_at)}</span>
          </div>
          {#if auth.isRoot}
            <button
              type="button"
              class="btn small ghost"
              disabled={rollingBackId !== null}
              onclick={() => void restore(bak)}
            >
              {rollingBackId === bak.id ? 'Restoring…' : 'Restore…'}
            </button>
          {/if}
        </li>
      {/each}
    </ul>
  {/if}

  {#if lastRollback}
    <div class="rb-report" data-testid="rollback-affected-runs">
      <div class="rb-title">
        <Icon name="warning" size={12} />
        Withdrew <span class="mono">v{lastRollback.withdrawn_semver}</span> → restored <span class="mono">v{lastRollback.restored_semver}</span>
      </div>
      <p class="rb-counts">
        Affected runs under withdrawn revision: <strong>{lastRollback.active_affected_count} active</strong>, <strong>{lastRollback.completed_affected_count} completed</strong>.
      </p>
      {#if lastRollback.affected_runs.length > 0}
        <ul class="rb-runs">
          {#each lastRollback.affected_runs as run (`${run.kind}:${run.id}:${run.state}:${run.matched_by}`)}
            <li>
              <span class="b-tag" class:withdrawn={run.state === 'active'} class:verified={run.state !== 'active'}>
                {run.state}
              </span>
              <span
                class="b-tag"
                class:verified={isConfirmedAffectedMatch(run.matched_by)}
                class:withdrawn={!isConfirmedAffectedMatch(run.matched_by)}
                title={run.matched_by}
              >
                {isConfirmedAffectedMatch(run.matched_by) ? 'confirmed' : 'possible'}
              </span>
              <span class="mono">{run.kind}</span>
              <span class="ellipsis" title={run.title}>{run.title || run.id}</span>
              {#if run.turn_ids && run.turn_ids.length > 0}
                <span class="dim mono">({plural(run.turn_ids.length, 'turn')})</span>
              {/if}
            </li>
          {/each}
        </ul>
      {/if}
    </div>
  {/if}
</div>

<style>
  .backups {
    display: flex;
    flex-direction: column;
    gap: 6px;
    border-block-start: 1px solid var(--border);
    padding-block-start: 12px;
  }
  .b-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }
  .b-head .section-title {
    margin: 0;
  }
  .small {
    margin: 0;
    font-size: var(--fs-xs);
  }
  .err {
    color: var(--danger);
  }
  .b-list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .b-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
    padding: 6px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    background: var(--surface-2);
  }
  .b-info {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .b-ver {
    font-size: var(--fs-xs);
    font-weight: 600;
    color: var(--text);
  }
  .b-meta {
    font-size: var(--fs-xs);
  }
  .b-tag {
    display: inline-block;
    width: fit-content;
    padding: 1px 6px;
    border-radius: 999px;
    font-size: var(--fs-xs);
    font-weight: 500;
  }
  .b-tag.verified {
    background: var(--success-soft);
    color: var(--success);
  }
  .b-tag.withdrawn {
    background: var(--warning-soft);
    color: var(--warning);
  }
  .rb-report {
    margin-block-start: 6px;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    border: 1px solid color-mix(in srgb, var(--warning) 40%, transparent);
    background: var(--warning-soft);
    display: flex;
    flex-direction: column;
    gap: 6px;
    font-size: var(--fs-xs);
  }
  .rb-title {
    display: flex;
    align-items: center;
    gap: 4px;
    font-weight: 600;
    color: var(--text);
  }
  .rb-counts {
    margin: 0;
    color: var(--text-dim);
  }
  .rb-runs {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .rb-runs li {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
  }
</style>
