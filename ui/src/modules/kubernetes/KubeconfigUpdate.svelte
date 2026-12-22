<script lang="ts">
  import { onDestroy, untrack } from 'svelte';
  import { ApiError } from '../../lib/api/client';
  import { k8sApi } from '../../lib/api/k8s';
  import type { K8sCluster, K8sDiscoveredContext } from '../../lib/api/types';
  import Modal from '../../lib/components/Modal.svelte';
  import PathField from '../../lib/components/PathField.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import { confirmer } from '../../lib/confirm.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { k8s } from '../../lib/stores/k8s.svelte';
  import { resourceAccess } from '../../lib/stores/resource-access.svelte';
  import { toasts } from '../../lib/toast.svelte';

  let { cluster, onreload, onclose }: { cluster: K8sCluster; onreload: (c: K8sCluster) => void; onclose: () => void } = $props();
  const row = untrack(() => $state.snapshot(cluster));
  const revision = untrack(() => k8s.accessRevision);
  const eks = row.source === 'eks';
  const account = row.aws_account_id?.trim();
  const metadata = (value: unknown) => typeof value === 'string' ? value.trim() : '';
  const region = metadata(row.params?.eks_region);
  const name = metadata(row.params?.eks_cluster);
  const missing = eks && !(account && region && name);
  let path = $state(row.kubeconfig_path ?? '');
  let defaults = $state(!row.kubeconfig_path);
  let context = $state(row.context_name);
  let contexts = $state.raw<K8sDiscoveredContext[]>();
  let discovering = $state(false);
  let discoverError = $state('');
  let reviewing = $state(false);
  let busy = $state(false);
  let conflict = $state(false);
  let error = $state('');
  let closed = false;
  onDestroy(() => { closed = true; });

  const current = $derived(k8s.clusters.find(c => c.id === row.id));
  const canReview = $derived(auth.isRoot && k8s.accessRevision === revision
    && resourceAccess.can('k8s_cluster', row.id, 'configure', 'kubernetes', 'admin'));
  function unchanged(): boolean {
    const now = current;
    return !!now && now.source === row.source && now.name === row.name && now.context_name === row.context_name
      && now.kubeconfig_path === row.kubeconfig_path && now.aws_account_id === row.aws_account_id
      && now.params?.eks_region === row.params?.eks_region && now.params?.eks_cluster === row.params?.eks_cluster
      && now.updated_at === row.updated_at && canReview;
  }

  const stale = $derived(conflict || !unchanged());
  const newer = $derived(stale && canReview && current?.source === row.source && current.updated_at !== row.updated_at ? current : null);
  const ready = $derived(!busy && !discovering && !stale && (eks ? !missing : !!context.trim() && (defaults || !!path.trim())));

  /** The usual two places, or the contexts of one file picked with Browse…. */
  async function discover(file?: string): Promise<void> {
    if (closed || stale || !unchanged() || discovering || busy || eks) return;
    discovering = true;
    discoverError = '';
    contexts = undefined;
    try {
      contexts = (await (file ? k8sApi.previewKubeconfig({ kubeconfig_path: file }) : k8sApi.discover())).contexts;
    } catch {
      discoverError = file ? 'Check that this file is a kubeconfig, or enter the context below.' : 'Check that kubectl is available or enter the file and context below.';
    } finally {
      discovering = false;
    }
  }

  function pick(select: HTMLSelectElement): void {
    const choice = contexts?.[select.selectedIndex - 1];
    if (!choice) return;
    path = choice.kubeconfig_path;
    defaults = !path;
    context = choice.name;
    select.selectedIndex = 0;
    error = '';
  }

  async function save(): Promise<void> {
    if (!ready || closed || reviewing || !unchanged()) return;
    error = '';
    try {
      const file = defaults ? '' : path.trim();
      const target = context.trim();
      if (!eks) {
        reviewing = true;
        const ok = await confirmer.ask(
          'Future connections will use this context. Otto keeps the current access settings and leaves the file unchanged.',
          {
            title: 'Update kubeconfig?',
            confirmLabel: 'Save changes',
            detail: {
              label: row.name,
              text: `${file || 'Default kubeconfig'}\nContext: ${target}`,
              audience: 'Everyone with access to this saved cluster will use this target.',
            },
          },
        );
        if (!ok || closed || !unchanged()) return;
      }
      busy = true;
      const revisionCheck = { expected_updated_at: row.updated_at };
      const result = eks
        ? await k8sApi.refreshKubeconfig(row.id, revisionCheck)
        : await k8sApi.updateCluster(row.id, { ...revisionCheck, kubeconfig_path: file, context_name: target });
      if (result.id !== row.id || result.source !== row.source) throw new Error();
      if (!auth.isRoot || k8s.accessRevision !== revision || !k8s.clusters.some(c => c.id === row.id)) return;
      k8s.applyKubeconfig(result);
      toasts.success('Kubeconfig updated', row.name);
      onclose();
    } catch (e) {
      if (e instanceof ApiError && e.status === 409) {
        conflict = true;
        if (!closed && k8s.accessRevision === revision) void k8s.loadClusters(true);
        return;
      }
      error = eks
        ? 'Couldn’t refresh the kubeconfig. Check the linked AWS account and EKS access, then try again.'
        : 'Couldn’t save the kubeconfig. Check the file path and context, then try again.';
    } finally {
      reviewing = false;
      busy = false;
    }
  }
</script>

<Modal title="Update kubeconfig" width={500} dismissable={!busy} {onclose}>
  <div class="config">
    <strong dir="auto">{row.name}</strong>
    {#if eks}
      {#if missing}
        <p>The saved account, EKS cluster or region is missing. Check the cluster in AWS before refreshing.</p>
      {:else}
        <dl>
          <dt>EKS cluster</dt><dd><bdi>{name}</bdi></dd>
          <dt>Region</dt><dd><bdi>{region}</bdi></dd>
          <dt>AWS account link</dt><dd><bdi>{account}</bdi></dd>
        </dl>
        <p>Otto will contact AWS and replace this cluster’s managed kubeconfig for everyone who uses it. Your own kubeconfig stays unchanged.</p>
      {/if}
    {:else}
      <p>Choose a file on the computer running Otto. Otto saves the path and context and leaves the file unchanged.</p>
      <div class="discover">
        <button class="btn small" disabled={discovering || busy || stale} title="Look in ~/.kube/config and $KUBECONFIG" onclick={() => void discover()}>{discovering ? 'Finding…' : contexts ? 'Rescan' : 'Find contexts'}</button>
        <span role="status">{contexts?.length === 0 ? 'No contexts found. Enter one below.' : ''}</span>
      </div>
      <LoadState what="contexts" variant="compact" error={discoverError} empty onretry={() => void discover()} />
      {#if contexts?.length}
        <label>Discovered contexts
          <select class="input" disabled={busy || stale} onchange={e => pick(e.currentTarget)}>
            <option value="">Choose a context and file…</option>
            {#each contexts as c, i}
              <option value={i}>{c.name} · {c.kubeconfig_path || 'Default kubeconfig'}</option>
            {/each}
          </select>
        </label>
      {/if}
      <label class="check"><input type="checkbox" bind:checked={defaults} disabled={busy || stale} /> Use default kubeconfig</label>
      {#if !defaults}
        <!-- Not a wrapping <label>: it would also name (and click) Browse…. -->
        <div class="file">
          <label for="k8s-update-path">File path</label>
          <PathField files start="~/.kube/" disabled={busy || stale} bind:value={path} onpick={(file) => void discover(file)}>
            <input id="k8s-update-path" type="text" class="input mono" dir="ltr" bind:value={path} disabled={busy || stale} autocapitalize="off" autocorrect="off" spellcheck={false} placeholder="~/.kube/config" />
          </PathField>
        </div>
      {/if}
      <label>Context
        <input type="text" class="input mono" dir="ltr" bind:value={context} disabled={busy || stale} autocapitalize="off" autocorrect="off" spellcheck={false} />
      </label>
    {/if}
    <p role="alert">{!stale ? error
      : !canReview ? 'Your access changed. Close this dialog to check your access.'
      : !current ? 'This cluster is no longer available.'
      : newer ? 'This cluster changed. Review the latest settings before trying again.'
      : 'This cluster changed. Close and reopen Update kubeconfig to check the latest settings.'}</p>
    {#if newer}
      <p>Saved cluster · <bdi>{newer.name}</bdi>{#if !eks} · Loading it will replace the edits shown here.{/if}</p>
      <button class="btn" type="button" onclick={() => newer && onreload(newer)}>Load latest settings</button>
    {/if}
  </div>
  {#snippet footer()}
    <button class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    <button class="btn primary" disabled={!ready} title={ready || busy || stale || eks ? undefined : 'Enter a file path and a context first'} onclick={save}>{busy ? 'Updating…' : eks ? 'Refresh from EKS' : 'Review changes…'}</button>
  {/snippet}
</Modal>

<style>
  .config, label { display: flex; flex-direction: column; gap: 12px; min-width: 0; overflow-wrap: anywhere; }
  label { gap: 6px; }
  .file { display: grid; gap: 6px; min-width: 0; }
  .discover, .check { display: flex; flex-direction: row; align-items: center; flex-wrap: wrap; gap: 8px; }
  label > select, label > input[type="text"] { width: 100%; min-width: 0; }
  p, dl, dd { margin: 0; }
  dl { display: grid; grid-template-columns: auto minmax(0, 1fr); gap: 8px 14px; }
  dt { color: var(--text-dim); }
  [role="alert"] { color: var(--danger); }
  [role="alert"]:empty { display: none; }
</style>
