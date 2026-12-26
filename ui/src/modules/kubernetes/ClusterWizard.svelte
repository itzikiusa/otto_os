<script lang="ts">
  // Add / edit cluster sheet. Add = two steps: (1) pick contexts from
  // `/k8s/discover` (multi-select), paste a kubeconfig, or jump to AWS/EKS;
  // (2) name (single pick), default namespace, environment → save, then a
  // best-effort connectivity test toasts per cluster. Edit = step 2 only,
  // PATCHing the row; root can also "Replace kubeconfig…" (pasted clusters:
  // new YAML; file clusters: another path) — the Context field then offers
  // the NEW file's contexts. The stored kubeconfig is never shown or prefilled.
  import { onDestroy, untrack } from 'svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import EmptyState from '../../lib/components/EmptyState.svelte';
  import { onTabKey } from '../../lib/tabKeys';
  import { radioKey } from '../../lib/radioKey';
  import PathField from '../../lib/components/PathField.svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import SigninPicker from '../../lib/components/signin/SigninPicker.svelte';
  import Skeleton from '../../lib/components/Skeleton.svelte';
  import { router } from '../../lib/router.svelte';
  import { k8s } from '../../lib/stores/k8s.svelte';
  import { k8sApi } from '../../lib/api/k8s';
  import { toasts } from '../../lib/toast.svelte';
  import { loadErrorText } from '../../lib/loadError';
  import { toastError } from '../../lib/toastError';
  import { confirmer } from '../../lib/confirm.svelte';
  import { plural } from '../../lib/plural';
  import { keyAt } from '../../lib/eachKeys';
  import type { Environment, K8sCluster, K8sDiscoveredContext, PatchK8sClusterReq } from '../../lib/api/types';

  interface Props {
    existing?: K8sCluster | null;
    onclose: () => void;
    /** EKS rows: open the existing "Update kubeconfig" (refresh from AWS) flow. */
    onrefresheks?: () => void;
  }
  let { existing = null, onclose, onrefresheks }: Props = $props();

  type Mode = 'contexts' | 'paste' | 'eks';
  const ENVS: Environment[] = ['dev', 'staging', 'prod'];

  // Initial values are snapshotted from the prop on purpose (the sheet is
  // remounted per open) — hence `untrack`.
  const init = untrack(() => existing);
  let step = $state<1 | 2>(init ? 2 : 1);
  let mode = $state<Mode>('contexts');
  let busy = $state(false);
  let error = $state('');
  let picker = $state<ReturnType<typeof SigninPicker> | null>(null);
  /** The cluster is stored either way; a sign-in that isn't says so on its own. */
  const saveSignin = (id: string): Promise<void> =>
    picker?.save(id).catch((e: unknown) => void toastError('Couldn’t set the sign-in', e)) ?? Promise.resolve();

  // step 1 — contexts
  let contexts: K8sDiscoveredContext[] = $state.raw([]);
  let discovering = $state(false);
  /** Another kubeconfig to read the contexts from; blank = the usual two places. */
  let ctxFile = $state('');
  let discoverError = $state('');
  let ctxFilter = $state('');
  let picked = $state.raw<Set<string>>(new Set());
  const ctxKey = (c: K8sDiscoveredContext): string => `${c.kubeconfig_path}::${c.name}`;
  const ctxHayCache = new WeakMap<K8sDiscoveredContext, string>();
  const ctxHay = (c: K8sDiscoveredContext): string => {
    let hay = ctxHayCache.get(c);
    if (hay === undefined) { hay = `${c.name}\0${c.cluster}\0${c.server ?? ''}`.toLowerCase(); ctxHayCache.set(c, hay); }
    return hay;
  };
  const filteredContexts = $derived.by(() => {
    const q = ctxFilter.trim().toLowerCase();
    return q ? contexts.filter((c) => ctxHay(c).includes(q)) : contexts;
  });
  const pickedList = $derived(contexts.filter((c) => picked.has(ctxKey(c))));

  // step 1 — paste
  let yamlText = $state('');
  let pasteContext = $state('');

  // step 2
  let name = $state(init?.name ?? '');
  let contextName = $state(init?.context_name ?? '');
  let kubeconfigPath = $state(init?.kubeconfig_path ?? '');
  let defaultNs = $state(init?.default_namespace ?? '');
  let knownNsText = $state((init?.known_namespaces ?? []).join(', '));
  const knownNsList = (): string[] => [...new Set(knownNsText.split(/[,\s]+/).map((s) => s.trim().toLowerCase()).filter(Boolean))];
  let env = $state<Environment>(init?.environment ?? 'dev');

  // edit — replace kubeconfig (root only). Blank = keep the stored one.
  const source = init?.source;
  let replaceOpen = $state(false);
  let newYaml = $state('');
  let newPath = $state('');
  /** Contexts of the NEW kubeconfig (`POST /k8s/discover`); null = not read. */
  let newContexts = $state.raw<K8sDiscoveredContext[] | null>(null);
  let newContext = $state('');
  let previewing = $state(false);
  let previewError = $state('');
  const replacement = $derived(
    !init || !auth.isRoot ? '' : source === 'imported' ? newYaml.trim() : source === 'kubeconfig' ? newPath.trim() : '',
  );
  const replacing = $derived(!!replacement && !(source === 'kubeconfig' && replacement === init?.kubeconfig_path));
  const previewStatus = $derived(
    !replacing ? '' : previewError || (previewing ? 'Reading the new kubeconfig…'
      : newContexts?.length === 0 ? 'The new kubeconfig has no contexts.'
      : newContexts ? `${plural(newContexts.length, 'context')} found.` : ''),
  );
  const replaceReady = $derived(!replacing || (!previewing && !!newContexts?.length && !!newContext));

  // Read the new file's contexts shortly after the input settles; only the
  // latest input's answer lands.
  let previewSeq = 0;
  let previewTimer: ReturnType<typeof setTimeout> | null = null;
  onDestroy(() => { previewSeq++; if (previewTimer) clearTimeout(previewTimer); });
  $effect(() => {
    const value = replacing ? replacement : '';
    untrack(() => schedulePreview(value));
  });
  function schedulePreview(value: string): void {
    if (previewTimer) clearTimeout(previewTimer);
    const seq = ++previewSeq;
    newContexts = null;
    previewError = '';
    previewing = !!value;
    if (!value) return;
    previewTimer = setTimeout(async () => {
      try {
        const r = await k8sApi.previewKubeconfig(source === 'imported' ? { kubeconfig_yaml: value } : { kubeconfig_path: value });
        if (seq !== previewSeq) return;
        newContexts = r.contexts;
        // Keep the current context when the new file still has it.
        const keep = contextName.trim();
        newContext = r.contexts.some((c) => c.name === keep) ? keep : '';
      } catch (e) {
        if (seq === previewSeq) previewError = loadErrorText(e);
      } finally {
        if (seq === previewSeq) previewing = false;
      }
    }, 400);
  }

  $effect(() => {
    if (existing || !auth.isRoot) return;
    untrack(() => void discover());
  });

  let discoverSeq = 0;
  async function discover(): Promise<void> {
    const seq = ++discoverSeq;
    const file = ctxFile.trim();
    discovering = true;
    discoverError = '';
    try {
      const r = file ? await k8sApi.previewKubeconfig({ kubeconfig_path: file }) : await k8sApi.discover();
      if (seq !== discoverSeq) return;
      contexts = r.contexts;
      // A pick from the previous file is no longer on screen: drop it.
      const keys = new Set(contexts.map(ctxKey));
      picked = new Set([...picked].filter((k) => keys.has(k)));
    } catch (e) {
      if (seq !== discoverSeq) return;
      contexts = [];
      discoverError = loadErrorText(e);
    } finally {
      if (seq === discoverSeq) discovering = false;
    }
  }

  function togglePick(c: K8sDiscoveredContext): void {
    const k = ctxKey(c);
    const next = new Set(picked);
    if (next.has(k)) next.delete(k);
    else next.add(k);
    picked = next;
  }

  const nextHint = $derived(
    mode === 'contexts' ? 'Pick at least one context first' : mode === 'paste' ? 'Paste a kubeconfig first' : 'EKS clusters are added from AWS',
  );
  const canNext = $derived(
    mode === 'contexts' ? pickedList.length > 0 : mode === 'paste' ? yamlText.trim().length > 0 : false,
  );

  function next(): void {
    error = '';
    if (mode === 'contexts' && pickedList.length === 1) {
      const c = pickedList[0];
      name = c.name;
      contextName = c.name;
      kubeconfigPath = c.kubeconfig_path;
      defaultNs = c.namespace ?? '';
    } else if (mode === 'paste') {
      name = name || pasteContext || '';
    }
    step = 2;
  }

  const singleName = $derived(existing !== null || mode === 'paste' || pickedList.length <= 1);
  const canSave = $derived(!busy && (singleName ? name.trim().length > 0 : true) && replaceReady);

  async function testAndToast(c: K8sCluster): Promise<void> {
    try {
      const r = await k8sApi.testCluster(c.id);
      if (r.ok) toasts.success(`Connected to ${c.name}`, `${r.server_version ?? ''} · ${r.latency_ms} ms`.trim());
      else toasts.warn(`Saved ${c.name}, but couldn’t reach it`, r.message);
      void k8s.loadCapabilities(c.id, true);
    } catch (e) {
      toasts.warn(`Saved ${c.name}, but couldn’t test it`, loadErrorText(e));
    }
  }

  async function save(): Promise<void> {
    if(!existing && !auth.isRoot)return;
    busy = true;
    error = '';
    try {
      if (existing) {
        const body: PatchK8sClusterReq = {
          name: name.trim(),
          known_namespaces: knownNsList(),
          ...(auth.isRoot ? {context_name:(replacing ? newContext : contextName.trim()) || existing.context_name,default_namespace:defaultNs.trim().toLowerCase() || null,environment:env} : {}),
        };
        if (replacing) {
          const ok = await confirmer.ask(
            'Everyone with access to this cluster will connect with the new kubeconfig. Otto keeps the cluster, its access rules and its settings.',
            {
              title: 'Replace kubeconfig?',
              confirmLabel: 'Replace',
              detail: {
                label: existing.name,
                text: `${source === 'imported' ? 'Pasted kubeconfig (replaces Otto’s stored copy)' : replacement}\nContext: ${newContext}`,
                audience: 'Everyone with access to this saved cluster will use this kubeconfig.',
              },
            },
          );
          if (!ok) return;
          // Pinned to the row this dialog opened, so a concurrent edit is never overwritten.
          body.expected_updated_at = existing.updated_at;
          if (source === 'imported') body.kubeconfig_yaml = newYaml;
          else body.kubeconfig_path = replacement;
        }
        const c = await k8s.updateCluster(existing.id, body);
        await saveSignin(c.id);
        toasts.success(replacing ? 'Kubeconfig replaced' : 'Cluster updated', c.name);
        onclose();
        if (replacing) void testAndToast(c);
        return;
      }
      const created: K8sCluster[] = [];
      const known = knownNsList();
      if (mode === 'paste') {
        let imported = await k8s.importCluster({
          name: name.trim(),
          kubeconfig_yaml: yamlText,
          context_name: pasteContext.trim() || null,
          default_namespace: defaultNs.trim().toLowerCase() || null,
          environment: env,
        });
        // UX #88: persist manually entered fallback namespaces for pasted kubeconfigs too.
        if (known.length > 0) {
          try {
            imported = await k8s.updateCluster(imported.id, { known_namespaces: known });
          } catch (e) {
            toasts.warn(`Imported ${imported.name}, but couldn’t save namespaces`, loadErrorText(e));
          }
        }
        created.push(imported);
      } else if (pickedList.length === 1) {
        created.push(
          await k8s.createCluster({
            name: name.trim(),
            source: 'kubeconfig',
            kubeconfig_path: kubeconfigPath || null,
            context_name: contextName.trim(),
            default_namespace: defaultNs.trim().toLowerCase() || null,
            environment: env,
            known_namespaces: known,
          }),
        );
      } else {
        for (const c of pickedList) {
          created.push(
            await k8s.createCluster({
              name: c.name,
              source: 'kubeconfig',
              kubeconfig_path: c.kubeconfig_path,
              context_name: c.name,
              default_namespace: defaultNs.trim().toLowerCase() || c.namespace || null,
              environment: env,
              // UX #88: include manual fallback namespaces in multi-context import too.
              known_namespaces: known,
            }),
          );
        }
      }
      if (created.length === 1) await saveSignin(created[0].id);
      onclose();
      // Best-effort tests after the sheet closes; each toasts its outcome.
      for (const c of created) void testAndToast(c);
      if (created.length === 1) router.go(`kubernetes/${encodeURIComponent(created[0].id)}`);
    } catch (e) {
      error = loadErrorText(e);
    } finally {
      busy = false;
    }
  }
</script>

<Modal title={existing ? 'Edit cluster' : step === 1 ? 'Add cluster' : 'Cluster details'} width={580} {onclose}>
  <div class="wiz" data-testid="k8s-cluster-wizard">
    {#if !auth.isRoot}<p class="hint">Owner manages credentials and native cluster settings. You can edit the name.</p>{/if}
    {#if step === 1}
      <div class="segmented modes" role="tablist" aria-label="Cluster source">
        <button role="tab" aria-selected={mode === 'contexts'} tabindex={mode === 'contexts' ? 0 : -1} onkeydown={onTabKey} class:active={mode === 'contexts'} onclick={() => (mode = 'contexts')}>From kubeconfig</button>
        <button role="tab" aria-selected={mode === 'paste'} tabindex={mode === 'paste' ? 0 : -1} onkeydown={onTabKey} class:active={mode === 'paste'} onclick={() => (mode = 'paste')}>Paste kubeconfig</button>
        <button role="tab" aria-selected={mode === 'eks'} tabindex={mode === 'eks' ? 0 : -1} onkeydown={onTabKey} class:active={mode === 'eks'} onclick={() => (mode = 'eks')}>From EKS</button>
      </div>

      {#if mode === 'contexts'}
        <p class="hint">Otto reads the file in place and never modifies it. Pick one or more contexts.</p>
        <div class="field file">
          <label for="k8s-ctx-file">Kubeconfig file</label>
          <PathField files start="~/.kube/" bind:value={ctxFile} onpick={() => void discover()}>
            <input dir="ltr" id="k8s-ctx-file" class="input mono" bind:value={ctxFile} onchange={() => void discover()}
              placeholder="~/.kube/config and $KUBECONFIG" autocapitalize="off" autocorrect="off" spellcheck={false} />
          </PathField>
        </div>
        <div class="ctx-tools">
          <input dir="ltr" class="input" placeholder="Filter contexts…" bind:value={ctxFilter} aria-label="Filter contexts" />
          <button class="btn ghost" onclick={() => void discover()} disabled={discovering} aria-label="Rescan" title="Rescan"><Icon name="refresh" size={13} /></button>
        </div>
        {#if discovering}
          <Skeleton rows={3} height={40} />
        {:else if discoverError}
          <LoadState what="contexts" variant="compact" error={discoverError} empty onretry={() => void discover()} />
        {:else if !contexts.length}
          <div class="hint">{ctxFile.trim() ? 'This file has no contexts. Choose another file, or paste a kubeconfig.' : 'No contexts found. Choose another file, paste a kubeconfig, or import from EKS.'}</div>
        {:else if !filteredContexts.length}
          <div class="hint">No contexts match “{ctxFilter.trim()}”. <button class="btn small" onclick={() => (ctxFilter = '')}>Clear filter</button></div>
        {:else}
          <div class="ctx-list" role="group" aria-label="Kubeconfig contexts">
            {#each filteredContexts as c (ctxKey(c))}
              {@const on = picked.has(ctxKey(c))}
              <label class="ctx" class:on>
                <input type="checkbox" checked={on} onchange={() => togglePick(c)} />
                <span class="ctx-main">
                  <span class="ctx-name" title={c.name}>{c.name}</span>
                  <span class="ctx-meta mono" title={`${c.cluster}${c.server ? ` · ${c.server}` : ''}`}>{c.cluster}{#if c.server}{' '}· {c.server}{/if}{#if c.namespace}{' '}· ns {c.namespace}{/if}</span>
                  <span class="ctx-meta mono dim" title={c.kubeconfig_path}>{c.kubeconfig_path}</span>
                </span>
              </label>
            {/each}
          </div>
        {/if}
      {:else if mode === 'paste'}
        <p class="hint">Otto stores the pasted file under its own data dir (0600) and never touches <span class="mono">~/.kube/config</span>.</p>
        <div class="field">
          <label for="k8s-yaml">kubeconfig YAML</label>
          <textarea dir="ltr" id="k8s-yaml" class="input mono grow" style:--min-rows={10} style:--max-rows={18} bind:value={yamlText} placeholder="apiVersion: v1&#10;kind: Config&#10;…" spellcheck="false"></textarea>
        </div>
        <div class="field">
          <label for="k8s-paste-ctx">Context name <span class="dim">(optional — defaults to the file’s current-context)</span></label>
          <input dir="ltr" id="k8s-paste-ctx" class="input mono" bind:value={pasteContext} />
        </div>
      {:else}
        <EmptyState
          icon="cloud"
          title="EKS clusters come from the AWS module"
          body="Pick an account → EKS → “Open in Kubernetes”. Otto runs aws eks update-kubeconfig into its own kubeconfig and links the cluster to that account."
          actionLabel="Go to AWS"
          actionIcon="external"
          actionKind="secondary"
          onaction={() => { onclose(); router.go('aws'); }}
        />
      {/if}
    {:else}
      {#if !existing && !singleName}
        <div class="picked-summary">
          <strong>{pickedList.length} contexts</strong> will be added, each named after its context:
          <ul>{#each pickedList as c (ctxKey(c))}<li class="mono">{c.name}</li>{/each}</ul>
        </div>
      {:else}
        <div class="field">
          <label for="k8s-name">Name</label>
          <input dir="auto" id="k8s-name" class="input" bind:value={name} placeholder="prod-eu-1" data-testid="k8s-wizard-name" />
        </div>
        {#if existing || mode === 'contexts'}
          <div class="field">
            <label for="k8s-ctx">Context</label>
            {#if replacing && newContexts?.length}
              <select dir="ltr" id="k8s-ctx" class="input mono" bind:value={newContext} disabled={busy} data-testid="k8s-new-context">
                <option value="" disabled>Choose a context from the new kubeconfig…</option>
                {#each newContexts as c, i (keyAt(c.name, i))}
                  <option value={c.name}>{c.name}{c.namespace ? ` · ns ${c.namespace}` : ''}</option>
                {/each}
              </select>
              {#if !newContext}<span class="hint">The current context isn’t in the new kubeconfig. Choose one.</span>{/if}
            {:else}
              <input dir="ltr" id="k8s-ctx" class="input mono" bind:value={contextName} readonly={!existing || !auth.isRoot || replacing} />
            {/if}
            {#if kubeconfigPath && !replacing}<span class="hint mono">{kubeconfigPath}</span>{/if}
          </div>
        {/if}
        {#if existing && auth.isRoot}
          <details class="replace" bind:open={replaceOpen} data-testid="k8s-replace-kubeconfig">
            <summary>Replace kubeconfig…</summary>
            <div class="replace-body">
            {#if source === 'imported'}
              <div class="field">
                <label for="k8s-new-yaml">New kubeconfig YAML</label>
                <textarea dir="ltr" id="k8s-new-yaml" class="input mono grow" style:--min-rows={8} style:--max-rows={18} bind:value={newYaml} disabled={busy}
                  placeholder="Paste a new kubeconfig to replace the stored one" spellcheck="false" autocapitalize="off" autocomplete="off"></textarea>
                <span class="hint">Leave it empty to keep the stored kubeconfig. Otto never shows the stored file.</span>
              </div>
            {:else if source === 'kubeconfig'}
              <div class="field">
                <label for="k8s-new-path">Kubeconfig file</label>
                <PathField files start={init?.kubeconfig_path || '~/.kube/'} disabled={busy} bind:value={newPath}>
                  <input dir="ltr" id="k8s-new-path" class="input mono" bind:value={newPath} disabled={busy}
                    placeholder={init?.kubeconfig_path || '~/.kube/config'} autocapitalize="off" autocorrect="off" spellcheck={false} />
                </PathField>
                <span class="hint">A file on the computer running Otto. Leave it empty to keep the current file. Otto reads it in place and never changes it.</span>
              </div>
            {:else}
              <p class="hint">Otto generates this kubeconfig from the linked AWS account, so it can’t be pasted over. Refresh it from AWS instead.</p>
              {#if onrefresheks}
                <button type="button" class="btn small refresh-eks" onclick={onrefresheks}>Refresh from AWS…</button>
              {/if}
            {/if}
            <p class="hint preview" class:err={!!previewError} role="status">{previewStatus}</p>
            </div>
          </details>
        {/if}
      {/if}
      <div class="field">
        <label for="k8s-ns">Default namespace <span class="dim">(blank = all namespaces)</span></label>
        <input dir="ltr" id="k8s-ns" disabled={!auth.isRoot} class="input mono" bind:value={defaultNs} placeholder="default" autocapitalize="off" autocorrect="off" spellcheck={false} />
      </div>
      <div class="field">
        <label for="k8s-known-ns">Namespaces <span class="dim">(optional)</span></label>
        <textarea dir="ltr" id="k8s-known-ns" class="input mono grow" style:--min-rows={3} bind:value={knownNsText} placeholder="koala-staging, koala-jobs" autocapitalize="off" autocorrect="off" spellcheck={false} data-testid="k8s-known-ns"></textarea>
        <span class="hint">Separate them with commas or new lines. The namespace picker offers these even when the cluster doesn’t let you list namespaces.</span>
      </div>
      {#if existing || singleName}
        <SigninPicker bind:this={picker} kind="k8s" consumerId={existing?.id ?? null} disabled={busy || !auth.isRoot} />
      {/if}
      <div class="field">
        <span class="lbl">Environment</span>
        <div class="env-row" role="radiogroup" aria-label="Environment">
          {#each ENVS as e (e)}
            <button
              type="button"
              class="env-chip"
              class:selected={env === e}
              class:prod={e === 'prod'}
              role="radio"
              aria-checked={env === e}
              tabindex={env === e ? 0 : -1}
              onkeydown={radioKey}
              disabled={!auth.isRoot} onclick={() => (env = e)}
            >{e}</button>
          {/each}
        </div>
        {#if env === 'prod'}<span class="hint danger">Production clusters get the prod treatment everywhere: red pill, and every destructive action asks you to type the resource name.</span>{/if}
      </div>
    {/if}

    {#if error}<div class="err">{error}</div>{/if}
  </div>

  {#snippet footer()}
    {#if step === 2 && !existing}
      <button class="btn ghost" disabled={busy} onclick={() => (step = 1)}>Back</button>
    {/if}
    <span class="spacer"></span>
    <button class="btn" disabled={busy} onclick={onclose}>Cancel</button>
    {#if step === 1}
      <button class="btn primary" disabled={!canNext || busy} title={canNext ? undefined : nextHint} onclick={next}>Next</button>
    {:else}
      <button class="btn primary" disabled={!canSave} title={canSave || busy ? undefined : !replaceReady ? 'Choose a readable kubeconfig and context first' : 'Enter a name first'} onclick={() => void save()} data-testid="k8s-wizard-save">
        {busy ? 'Saving…' : existing ? 'Save' : 'Save & test'}
      </button>
    {/if}
  {/snippet}
</Modal>

<style>
  .wiz {
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  .modes {
    align-self: flex-start;
  }
  .hint {
    font-size: var(--fs-s);
    color: var(--text-dim);
    line-height: 1.5;
    margin: 0;
  }
  .hint.danger {
    color: var(--danger);
  }
  .field.file {
    margin: 0;
  }
  .ctx-tools {
    display: flex;
    gap: 6px;
  }
  .ctx-tools .input {
    flex: 1;
  }
  .ctx-list {
    display: flex;
    flex-direction: column;
    gap: 4px;
    max-height: min(320px, 45vh);
    overflow-y: auto;
    border: 1px solid var(--border);
    border-radius: var(--radius-s);
    padding: 4px;
  }
  .ctx {
    display: flex;
    gap: 10px;
    align-items: flex-start;
    padding: 8px 10px;
    border-radius: var(--radius-s);
    cursor: pointer;
  }
  .ctx:hover {
    background: var(--hover);
  }
  .ctx.on {
    background: var(--accent-soft);
  }
  .ctx input {
    margin-top: 2px;
  }
  .ctx-main {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .ctx-name {
    overflow-wrap: anywhere;
    font-weight: 500;
    font-size: var(--fs-m);
  }
  .ctx-meta {
    font-size: var(--fs-xs);
    color: var(--text-dim);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .picked-summary {
    font-size: var(--fs-m);
    line-height: 1.5;
  }
  .picked-summary ul {
    margin: 6px 0 0;
    padding-inline-start: 18px;
    max-height: 160px;
    overflow: auto;
  }
  .lbl {
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .env-row {
    display: flex;
    gap: 6px;
  }
  .env-chip {
    height: 24px;
    padding: 0 12px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--surface-2);
    font-size: var(--fs-s);
    color: var(--text-dim);
    cursor: pointer;
    text-transform: capitalize;
    transition: background var(--dur-fast) ease-out, border-color var(--dur-fast) ease-out, color var(--dur-fast) ease-out;
  }
  .env-chip.selected {
    background: var(--accent-soft);
    border-color: var(--accent-line);
    color: var(--accent-text);
    font-weight: 500;
  }
  .env-chip.prod.selected {
    background: color-mix(in srgb, var(--status-exited) 18%, transparent);
    border-color: color-mix(in srgb, var(--status-exited) 55%, transparent);
    color: var(--danger);
  }
  .replace summary {
    cursor: pointer;
    font-size: var(--fs-s);
    color: var(--accent-text);
    inline-size: fit-content;
  }
  .replace-body {
    display: flex;
    flex-direction: column;
    gap: 10px;
    margin-block-start: 8px;
  }
  .refresh-eks {
    align-self: flex-start;
  }
  .preview:empty {
    display: none;
  }
  .err {
    color: var(--danger);
    font-size: var(--fs-s);
    white-space: pre-wrap;
  }
  .spacer {
    flex: 1;
  }
  .mono {
    font-family: var(--font-mono);
  }
  .dim {
    color: var(--text-dim);
    font-weight: 400;
  }
</style>
