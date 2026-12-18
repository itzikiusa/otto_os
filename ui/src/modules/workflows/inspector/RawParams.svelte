<script lang="ts">
  // Fallback raw-JSON params editor for unrecognised or future node kinds.
  import { announceShown } from '../../../lib/announce.svelte';
  import type { WorkflowNode } from '../../../lib/api/types';
  import { safeJsonParseResult } from '../../../lib/safeJson';

  export interface RawParamsDraft {
    text: string;
    error: string;
  }

  let {
    node,
    setParams,
    rawDraft = null,
    onrawchange,
  }: {
    node: WorkflowNode;
    setParams: (params: unknown) => void;
    rawDraft?: RawParamsDraft | null;
    onrawchange?: (draft: RawParamsDraft | null) => void;
  } = $props();

  const errId = $props.id();
  let draftText = $state('');
  let parseError = $state<string | null>(null);
  let lastSyncedKey = '';

  $effect.pre(() => {
    const serialized = node.params != null ? JSON.stringify(node.params, null, 2) : '';
    const key = `${node.id}:${serialized}`;
    if (rawDraft) {
      draftText = rawDraft.text;
      parseError = rawDraft.error;
      lastSyncedKey = key;
    } else if (key !== lastSyncedKey) {
      draftText = serialized;
      parseError = null;
      lastSyncedKey = key;
    }
  });

  function onInput(next: string): void {
    draftText = next;
    const trimmed = next.trim();
    if (!trimmed) {
      parseError = null;
      lastSyncedKey = `${node.id}:`;
      onrawchange?.(null);
      setParams(null);
      return;
    }
    const res = safeJsonParseResult<unknown>(trimmed);
    if (res.ok) {
      parseError = null;
      lastSyncedKey = `${node.id}:${JSON.stringify(res.value, null, 2)}`;
      onrawchange?.(null);
      setParams(res.value);
    } else {
      const msg = res.error instanceof Error ? res.error.message : 'Invalid JSON';
      parseError = msg;
      onrawchange?.({ text: next, error: msg });
    }
  }
</script>

<!-- Fallback raw-JSON editor for unrecognised or future node kinds -->
<label for="np-raw">Params (JSON)</label>
<textarea dir="ltr"
  id="np-raw"
  rows="5"
  placeholder="&#123;&#125;"
  aria-invalid={parseError ? 'true' : undefined}
  aria-describedby={parseError ? `${errId}-err` : undefined}
  value={draftText}
  oninput={(e) => onInput(e.currentTarget.value)}
></textarea>
{#if parseError}
  <p class="rp-err" id="{errId}-err" data-testid="wf-raw-params-error" use:announceShown={{ text: parseError, assertive: true }}>
    Invalid JSON: {parseError}
  </p>
{/if}

<style>
  .rp-err {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--danger);
  }
</style>
