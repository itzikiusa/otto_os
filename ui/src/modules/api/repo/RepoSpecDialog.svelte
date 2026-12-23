<script lang="ts">
  // The collection's whole OpenAPI document: read it here or save it.
  import Icon from '../../../lib/components/Icon.svelte';
  import LoadState from '../../../lib/components/LoadState.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { api } from '../../../lib/api/client';
  import type { Id } from '../../../lib/api/types';
  import { copyWithToast } from '../../../lib/clipboard';
  import { downloadBlob } from '../../../lib/downloadBlob';
  import { loadErrorText } from '../../../lib/loadError';
  import { apiClient } from '../../../lib/stores/apiClient.svelte';
  import { toastError } from '../../../lib/toastError';
  import { toasts } from '../../../lib/toast.svelte';
  import OpenApiView from '../../vault/OpenApiView.svelte'; // ui-guards: allow — the one OpenAPI viewer lives with the Vault
  import type { OpenApiSpec } from '../../vault/openApiHelpers'; // ui-guards: allow — its prop type
  import { repoBase } from './repoLinks.svelte';

  interface Props { id: Id; name: string; onclose: () => void }
  let { id, name, onclose }: Props = $props();

  let spec = $state.raw<OpenApiSpec | null>(null);
  let error = $state('');
  async function load(): Promise<void> {
    const wid = apiClient.wsId();
    if (!wid) return;
    error = '';
    try {
      spec = await api.get<OpenApiSpec>(`${repoBase(wid)}/collections/${encodeURIComponent(id)}/openapi`);
    } catch (e) {
      error = loadErrorText(e);
    }
  }
  $effect(() => void load());

  const text = (): string => JSON.stringify(spec, null, 2);
  async function save(): Promise<void> {
    const file = `${name.replace(/[^\w.-]+/g, '_') || 'collection'}.openapi.json`;
    try {
      if (await downloadBlob(new Blob([text()], { type: 'application/json' }), file)) toasts.success('Exported as OpenAPI', file);
    } catch (e) {
      toastError('Couldn’t save the OpenAPI file', e);
    }
  }
</script>

<Modal title="OpenAPI file of {name}" width={860} {onclose}>
  <LoadState what="the OpenAPI file" loading={!spec && !error} {error} empty={!spec} onretry={() => void load()}>
    {#if spec}<OpenApiView {spec} />{/if}
  </LoadState>
  {#snippet footer()}
    <button class="btn" onclick={() => void copyWithToast(text(), 'OpenAPI file')} disabled={!spec}><Icon name="copy" size={13} />Copy</button>
    <button class="btn" onclick={onclose}>Close</button>
    <button class="btn primary" onclick={() => void save()} disabled={!spec}><Icon name="download" size={13} />Save as JSON</button>
  {/snippet}
</Modal>
