<script lang="ts">
  // Sync… for one Argo CD application (DESIGN §8 "Actions"): the options
  // (revision, prune, dry run), then the confirmation in the same sheet — what
  // it does, on which application and who sees it; on a production-tagged
  // connection Sync stays disabled until the application's name is typed.
  import Modal from '../../../lib/components/Modal.svelte';
  import EnvBadge from '../../../lib/components/EnvBadge.svelte';
  import { announceShown } from '../../../lib/announce.svelte';
  import { isProdEnv } from '../../../lib/confirmProd';
  import { loadErrorText } from '../../../lib/loadError';
  import { toasts } from '../../../lib/toast.svelte';
  import { argocdApi, type ArgoAppRef } from '../../../lib/api/argocd';
  import type { ArgoCdActionResult, ArgoCdAppDetail, ArgoCdConnection } from '../../../lib/api/types';
  import { shortRev } from './argoModel';
  import { syncReady, whereText, whoSees } from './argoActions';

  interface Props {
    conn: ArgoCdConnection;
    r: ArgoAppRef;
    detail: ArgoCdAppDetail;
    onclose: () => void;
    ondone: (res: ArgoCdActionResult, target: ArgoAppRef) => void;
  }
  let { conn, r, detail, onclose, ondone }: Props = $props();

  let revision = $state('');
  let prune = $state(false);
  let dryRun = $state(false);
  let typed = $state('');
  let busy = $state(false);
  let error = $state('');
  const prod = $derived(isProdEnv(conn.environment));
  const ready = $derived(!busy && syncReady(conn, r.app, typed));

  async function submit(): Promise<void> {
    if (!ready) return;
    busy = true;
    error = '';
    try {
      const target = r;
      const res = await argocdApi.sync(target, { confirm_name: target.app, revision: revision.trim() || undefined, prune, dry_run: dryRun });
      toasts.success(dryRun ? 'Dry run started' : 'Sync started', res.message || whereText(conn, r.app));
      ondone(res, target);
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
    <button type="button" class="btn primary" class:danger={prod} disabled={!ready} onclick={() => void submit()} data-testid="argo-sync-go">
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
  .danger {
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
