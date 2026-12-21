<script lang="ts">
  import type { ImportedDoc } from '../../lib/api/importers';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { plural } from '../../lib/plural';
  import { announceShown } from '../../lib/announce.svelte';
  import { previewRequest } from './importPreview';

  let { doc }: { doc: ImportedDoc } = $props();
  const authNames = { none: 'None', bearer: 'Bearer', basic: 'Basic', api_key: 'API key', oauth2: 'OAuth 2.0' };
  const bodyNames = { none: 'None', json: 'JSON', raw: 'Raw', graphql: 'GraphQL', form: 'Form', multipart: 'Multipart' };
  const sourceNames = { session: 'Session', env: 'Environment', secret: 'Keychain', dynamic: 'Generated on send', missing: 'Missing' };
  let index = $state(0);
  const request = $derived(doc.format === 'postman-env' ? null : doc.requests[index]);
  const notes = $derived(doc.format === 'postman-env' ? [] : [...(doc.warnings ?? []), ...(request?.notes ?? [])]);
  const env = $derived(apiClient.activeEnv);
  const preview = $derived(request && previewRequest(request, apiClient.runtimeVars, env));
</script>

<section aria-label="Import preview" use:announceShown={'Import preview ready'}>
  <strong>{doc.name}</strong>
  {#if doc.format === 'postman-env'}
    <p>{plural(Object.keys(doc.variables).length, 'variable')} · {doc.secretKeys?.length ?? 0} stored in Keychain</p>
  {:else}
    <p>{plural(doc.requests.length, 'request')} · {env?.name ?? 'No environment selected'} · No requests sent</p>
    {#if request && preview}
      <select class="input" aria-label="Review imported request" bind:value={index}>
        {#each doc.requests as r, i}
          <option value={i}>{r.method} · {[...r.folderPath, r.name].join(' / ')}</option>
        {/each}
      </select>
      <code dir="ltr">{request.method} {preview.url}</code>
      <p>Authentication · {authNames[request.auth.type]} · Body · {bodyNames[request.body_mode]}</p>
      {#if preview.scripts.length}<p>Scripts · {preview.scripts.join(' · ')}</p>{/if}
      {#if notes.length}
        <div class="notice">
          <strong>Review before sending</strong>
          <ul>{#each notes as note}<li>{note}</li>{/each}</ul>
        </div>
      {/if}
      {#if preview.variables.length}
        <p>Variables before scripts</p>
        {#each preview.variables as variable}
          <code dir="ltr">{variable.name} · {sourceNames[variable.source]}</code>
        {/each}
      {/if}
      {#if preview.headers.length}<p>Headers</p><pre dir="ltr">{preview.headers.join('\n')}</pre>{/if}
      {#if preview.query.length}<p>Query</p><pre dir="ltr">{preview.query.join('\n')}</pre>{/if}
      {#if preview.body}<p>Sample body</p><pre dir="ltr">{preview.body}</pre>{/if}
    {:else}
      <p>No requests found. Choose a collection with requests.</p>
    {/if}
  {/if}
</section>

<style>
  section { display: grid; gap: 6px; grid-template-columns: minmax(0, 1fr); font-size: var(--fs-s); overflow-wrap: anywhere; }
  p { margin: 0; color: var(--text-dim); }
  select { margin-block: 4px; max-width: 100%; }
  @media (max-width: 640px) { select[aria-label] { min-height: 36px; } }
  pre, code { margin: 0; font-family: var(--font-mono); white-space: pre-wrap; }
  pre { background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-s); padding: 8px; max-height: 160px; overflow: auto; }
  ul { padding-inline-start: 16px; margin: 4px 0 0; }
  li + li { margin-block-start: 4px; }
  .notice { color: var(--text); background: var(--warning-soft); border-radius: var(--radius-s); padding: 6px 8px; }
</style>
