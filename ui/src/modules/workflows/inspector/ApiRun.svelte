<script lang="ts">
  import { onDestroy } from 'svelte';
  import type { WorkflowGraph, WorkflowNode, WorkflowSavedRequestParams } from '../../../lib/api/types';
  import { confirmer } from '../../../lib/confirm.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import { loadErrorText } from '../../../lib/loadError';
  import type { InspectorOptions } from './options.svelte';
  import { jsonValue, paramJson, paramStr, type SetParam } from './util';
  import { bodyLabel, choices, fieldsOf, modes, pathBindings, preview, slots, type RequestMeta } from './variables';
  import { savedRequest } from './savedRequest';
  import IdPicker from './IdPicker.svelte';
  import JsonLabel from './JsonLabel.svelte';
  import VariablePreview from './VariablePreview.svelte';

  let { node, graph, set, setParams, wsId, pickers, onzoom, onsource }: {
    node: WorkflowNode;
    graph: WorkflowGraph;
    set: SetParam;
    setParams: (params: unknown) => void;
    wsId: string;
    pickers: InspectorOptions;
    onzoom: (field: string, label: string) => void;
    onsource?: (id: string) => void;
  } = $props();
  const id = $props.id();
  const current = $derived(paramStr(node, 'request_id'));
  const mode = $derived(paramStr(node, 'body_mode'));
  const variables = $derived(choices(graph, node));
  const map = $derived(pathBindings(node));
  let saved = $state.raw<RequestMeta>();
  let loadError = $state('');
  let retry = $state(0);
  let pickerVersion = $state(0);
  let disposed = false;
  onDestroy(() => { disposed = true; });

  $effect(() => {
    const requestId = current;
    retry;
    loadError = '';
    saved = undefined;
    if (!requestId) return;
    let obsolete = false;
    void savedRequest(wsId, requestId).then(row => {
      if (!obsolete) saved = row;
    }).catch(e => { if (!obsolete) loadError = loadErrorText(e); });
    return () => { obsolete = true; };
  });

  const target = $derived(current ? saved?.target ?? '' : paramStr(node, 'url'));
  const params = $derived([...new Set([...slots(target), ...Object.keys(map)])]);
  const issue = $derived(saved ? preview(graph, node, {}, {}, saved).issue : '');
  async function choose(requestId: string) {
    if (requestId === current) return;
    const row = pickers.requests.rows(wsId)?.find(r => r.id === requestId);
    if (requestId && !row) return;
    const old = fieldsOf(node.params);
    if (Object.keys(old).some(key => key !== 'method') &&
        !await confirmer.ask('Replace this step’s request and parameter mappings? The saved request in API Client stays unchanged.', {
          title: 'Change request', confirmLabel: 'Replace request',
        })) {
      // Restore the native select after declining replacement.
      pickerVersion++;
      return;
    }
    if (disposed) return;
    setParams(row ? { request_id: row.id, method: row.method, request_updated_at: row.updated_at } satisfies WorkflowSavedRequestParams : { method: 'GET' });
  }

  function bind(key: string, source: string) {
    const next = { ...map };
    if (source) {
      set('path_bindings', { ...next, [key]: source });
      return;
    }
    delete next[key];
    set('path_bindings', Object.keys(next).length ? next : undefined);
  }
  function changeMode(next: string) {
    const p = { ...fieldsOf(node.params) };
    // Legacy JSON holds a value. Explicit modes hold the exact wire text.
    if (!mode && next === 'json' && p.body != null) p.body = JSON.stringify(p.body);
    if (mode && !next && typeof p.body === 'string') p.body = jsonValue(p.body);
    if (next) p.body_mode = next;
    else delete p.body_mode;
    setParams(p);
  }
</script>

<label for="{id}-request">Request</label>
{#key pickerVersion}
<IdPicker id="{id}-request" cache={pickers.requests} key={wsId} value={current}
  toOptions={(rows) => rows?.map(r => ({ id: r.id, label: r.method + ' · ' + r.name })) ?? null}
  noun="saved request" what="saved requests" emptyLabel="Define in this step" emptyHint="Save a request in API Client to reuse it here."
  placeholder="Saved request ID" onchange={(v) => void choose(v)} />
{/key}

{#if current}
  {#if saved}
    <p class="ar-target"><strong>{saved.name}</strong> · {bodyLabel(saved.mode)}<br /><bdi dir="ltr">{saved.method} {saved.target}</bdi></p>
    {#if saved.issue}
      <p class="ar-warning">{saved.issue}</p>
    {:else if saved.updated !== fieldsOf(node.params).request_updated_at || saved.method !== paramStr(node, 'method')}
      {#if issue}<p class="ar-warning">{issue}</p>{/if}
      <button class="btn small" type="button" onclick={() => {
        if (!saved) return;
        setParams({ ...fieldsOf(node.params), method: saved.method, request_updated_at: saved.updated });
      }}>Use this revision</button>
    {/if}
    <p class="node-hint">Uses the saved body, headers, authentication and HTTP settings. Edits in API Client require review here.</p>
  {:else}
    <LoadState what="saved request" variant="compact" error={loadError || null} empty loading={!loadError} onretry={() => retry++} />
  {/if}
{:else}
  <label for="np-method">Method</label>
  <select id="np-method" value={paramStr(node, 'method') || 'GET'} onchange={(e) => set('method', e.currentTarget.value)}>
    {#each ['GET','POST','PUT','PATCH','DELETE','HEAD','OPTIONS'] as m (m)}
      <option value={m}>{m}</option>
    {/each}
  </select>
  <label for="np-url">URL</label>
  <input dir="ltr" id="np-url" type="url" placeholder={'https://api.example.com/records/{{id}}'}
    value={paramStr(node, 'url')} oninput={(e) => set('url', e.currentTarget.value)} />
  <label for="{id}-mode">Body mode</label>
  <select id="{id}-mode" value={mode} onchange={(e) => changeMode(e.currentTarget.value)}>
    <option value="">Legacy JSON value</option>
    {#each modes as m (m)}<option value={m}>{bodyLabel(m)}</option>{/each}
    {#if mode && !modes.includes(mode)}<option value={mode}>Unsupported · {mode}</option>{/if}
  </select>
  {#if mode !== 'none'}
    <JsonLabel forId="np-body" label={mode ? 'Request body' : 'Body (JSON, optional)'} onzoom={() => onzoom('body', mode ? 'Request body' : 'Body (JSON, optional)')} />
    <textarea dir="ltr" id="np-body" rows="3" placeholder={mode === 'raw' ? 'Text' : '{}'}
      value={paramJson(node, 'body')} oninput={(e) => set('body', mode ? e.currentTarget.value : jsonValue(e.currentTarget.value))}></textarea>
    {#if mode === 'json'}<p class="node-hint">Sent as written. Include quotes for a JSON string.</p>{/if}
  {/if}
{/if}

{#if params.length}
  <span class="np-label np-sec">Path parameters</span>
  {#each params as key, i (key)}
    {@const value = Object.hasOwn(map, key) ? map[key] : ''}
    <label for="{id}-binding-{i}">{key}</label>
    <select id="{id}-binding-{i}" value={value} onchange={(e) => bind(key, e.currentTarget.value)}>
      <option value="">Use API Client value</option>
      {#each variables as v (v.path)}
        <option value={v.path}>{v.hint} · {v.path}</option>
      {/each}
      {#if value && !variables.some(v => v.path === value)}<option {value}>{value}</option>{/if}
    </select>
    {#if value}
      <input type="text" dir="ltr" aria-label={'Source path for ' + key} {value}
        oninput={(e) => bind(key, e.currentTarget.value)} />
    {/if}
  {/each}
  <p class="node-hint">Each mapped value must be text or a number. Append a field such as <code>.body.id</code> to select it from a step.</p>
  <VariablePreview {graph} {node} {saved} {onsource} />
{/if}

<style>
  .ar-target, .ar-warning { font-size: var(--fs-s); overflow-wrap: anywhere; margin: 0; line-height: 1.5; }
  .ar-warning { color: var(--warning); }
</style>
