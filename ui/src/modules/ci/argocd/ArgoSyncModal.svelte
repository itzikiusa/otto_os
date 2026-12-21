<script lang="ts">
  // Sync… for one Argo CD application (DESIGN §8 "Actions"): the options
  // (revision, prune, dry run), then the confirmation in the same sheet — what
  // it does, on which application and who sees it; on a production-tagged
  // connection Sync stays disabled until the application's name is typed.
  import { plural } from '../../../lib/plural';
  import { onMount } from 'svelte';
  import { resourceId, resourceName } from './deployment';
  import { nextWindow, scope } from './syncPlan';
  import Modal from '../../../lib/components/Modal.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { isProdEnv } from '../../../lib/confirmProd';
  import { loadErrorText } from '../../../lib/loadError';
  import { toasts } from '../../../lib/toast.svelte';
  import { argocdApi, type ArgoAppRef } from '../../../lib/api/argocd';
  import type { ArgoCdActionResult, ArgoCdAppDetail, ArgoCdConnection } from '../../../lib/api/types';
  import type { Watch } from './deployment';
  import { shortRev } from './argoModel';
  import { syncReady, whereText, whoSees } from './argoActions';

  interface Props {
    conn: ArgoCdConnection;
    r: ArgoAppRef;
    detail: ArgoCdAppDetail;
    onclose: () => void;
    ondone: (res: ArgoCdActionResult, target: ArgoAppRef, tracking?: Watch) => void;
  }
  let { conn, r, detail, onclose, ondone }: Props = $props();

  let revision = $state('');
  let prune = $state(false);
  let dryRun = $state(false);
  let typed = $state('');
  let busy = $state(false);
  let error = $state('');
  let selective = $state(false);
  let chosen = $state<string[]>([]);
  let windowText = $state('Reading sync windows…');
  onMount(() => {
    void argocdApi.windows(r).then(({ windows }) => {
      const at = nextWindow(windows);
      windowText = windows?.can_sync ? 'Sync currently permitted' : at
        ? 'Next estimated sync · ' + new Date(at).toLocaleString(undefined, {dateStyle:'medium',timeStyle:'long'})
        : 'Next sync window unknown. Check the project schedule in Argo CD.';
    }, () => windowText = 'Sync window unavailable. Argo CD checks permission on submission.');
  });
  const plan = $derived(scope(detail.resources, selective ? chosen : null, prune));
  const prod = $derived(isProdEnv(conn.environment));
  const ready = $derived(!busy && plan.valid && (!selective || detail.selective_sync === true) && syncReady(conn, r.app, typed));

  async function submit(): Promise<void> {
    if (!ready) return;
    busy = true;
    error = '';
    try {
      const target = r;
      const tracking = dryRun ? undefined : { previous:detail.last_operation?.started_at, revision:revision.trim(), accepted:Date.now() };
      const resources = selective ? plan.selected.map(({ group, kind, name, namespace }) => ({group,kind,name,namespace})) : undefined;
      const res = await argocdApi.sync(target, { resources, confirm_name: target.app, revision: revision.trim() || undefined, prune, dry_run: dryRun });
      toasts.success(dryRun ? 'Dry run started' : 'Sync started', res.message || whereText(conn, r.app));
      ondone(res, target, tracking);
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title={prod ? 'Sync on production?' : 'Sync application'} width={480} bottom dismissable={!busy} {onclose}>
  <div class="sync" data-testid="argo-sync">
    <div class="where"><span class="mono" dir="ltr">{r.app}</span> <span class="dim">on {conn.name}</span> <EnvBadge env={conn.environment} /></div>
    <dl class="facts">
      <dt>Now</dt><dd>{detail.sync} · {detail.health}</dd>
      {#if detail.revision}<dt>Revision</dt><dd class="mono" dir="ltr">{shortRev(detail.revision)}</dd>{/if}
      {#if detail.repo}<dt>Source</dt><dd class="mono" dir="ltr">{detail.repo}{detail.path ? ` · ${detail.path}` : ''}{detail.target_revision ? ` @ ${detail.target_revision}` : ''}</dd>{/if}
    </dl>
    <div class="field">
      <label for="argo-sync-rev">Revision <span class="dim">(empty: the target revision)</span></label>
      <input id="argo-sync-rev" class="input mono" dir="ltr" bind:value={revision} disabled={busy} placeholder={detail.target_revision ?? 'HEAD'} autocapitalize="off" spellcheck={false} />
    </div>
    <p class="hint">{windowText}</p>
    {#if detail.selective_sync}
      <label class="check"><input type="checkbox" bind:checked={selective} disabled={busy} /> Sync selected resources only</label>
    {:else if selective}
      <p class="err">Selective sync is unavailable. Reopen the application before continuing.</p>
    {/if}
    {#if selective}
      <p class="hint">Select up to 200 resources. Selective sync skips hooks and creates no rollback history.</p>
      <div class="choices">
        {#each detail.resources.filter(x => !x.hook) as x (resourceId(x))}
          <label class="check"><input type="checkbox" value={resourceId(x)} bind:group={chosen} disabled={busy} />
            {resourceName(x)} · {x.requires_pruning ? 'prune candidate' : x.status ?? 'unknown'}
          </label>
        {:else}<p class="hint">No selectable resources.</p>{/each}
      </div>
    {/if}
    <p class="hint">Estimated scope · {plural(plan.affected, 'resource')} at the current target. {revision.trim() ? 'A different revision can change this list.' : ''}</p>
    {#if plan.deletions.length}
      <details class="choices" open={prune}>
        <summary>{plan.deletions.length} absent from Git · {prune ? 'marked for deletion' : 'kept unless pruning is enabled'}</summary>
        {#each plan.deletions as x (resourceId(x))}<div>{resourceName(x)}</div>{/each}
      </details>
    {/if}
    {#if selective && !plan.valid}<p class="hint">Check the selection. Prune candidates require pruning.</p>{/if}
    <label class="check"><input type="checkbox" bind:checked={prune} disabled={busy} /> Prune: delete resources that are no longer in git</label>
    <label class="check"><input type="checkbox" bind:checked={dryRun} disabled={busy} /> Dry run: show what would change, apply nothing</label>
    <p class="hint">{whoSees(conn)}</p>
    {#if prod}
      <div class="field">
        <label for="argo-sync-typed" class="danger">Production: type “{r.app}” to sync</label>
        <input id="argo-sync-typed" class="input mono" dir="ltr" bind:value={typed} disabled={busy} autocapitalize="off" autocomplete="off" spellcheck={false} data-testid="argo-sync-typed" />
      </div>
    {/if}
    {#if error}<p class="err" use:announceShown={{ text: error, assertive: true }}>{error}</p>{/if}
  </div>
  {#snippet footer()}
    <button type="button" class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    <button type="button" class="btn" class:primary={!prod} class:danger-solid={prod} class:argo-prod-submit={prod} disabled={!ready} onclick={() => void submit()} data-testid="argo-sync-go">
      {busy ? 'Syncing…' : dryRun ? 'Dry run' : 'Sync'}
    </button>
  {/snippet}
</Modal>

<style>
  .sync {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .where {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-m);
  }
  .facts {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 2px 12px;
    margin: 0;
    font-size: var(--fs-s);
  }
  .facts dt {
    color: var(--text-dim);
  }
  .facts dd {
    margin: 0;
    overflow-wrap: anywhere;
  }
  .choices { max-block-size:24vh; overflow:auto; font-size:var(--fs-s); overflow-wrap:anywhere; }
  .choices > * { padding-block:4px; }
  .check {
    display: flex;
    gap: 8px;
    align-items: flex-start;
    font-size: var(--fs-s);
  }
  .hint,
  .dim {
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .hint {
    margin: 0;
  }
  /* Retain the filled confirmation treatment over the generic button hover. */
  .argo-prod-submit:hover:not(:disabled) {
    background: var(--danger-solid);
    color: var(--danger-contrast);
    border-color: var(--danger);
    filter: none;
  }
  label.danger {
    color: var(--danger);
  }
  .err {
    margin: 0;
    color: var(--danger);
    font-size: var(--fs-s);
    white-space: pre-wrap;
  }
  .mono {
    font-family: var(--font-mono);
  }
</style>
