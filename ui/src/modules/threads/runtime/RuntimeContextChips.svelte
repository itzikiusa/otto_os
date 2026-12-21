<script lang="ts">
  import { reviewNotes } from './reviewNotes.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import LazyMount from '../../../lib/components/LazyMount.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import type { ComposerContext } from './composerContext';
  import { sourceRequest, type SourceRequest } from './workspaceContext';

  let { context, onremove, onfocus, workspaceId, owner, cwd, sessionId, onpick }: {
    context: ComposerContext[];
    onremove: (id: string) => void;
    onfocus?: () => void;
    workspaceId?: string | null;
    owner?: string;
    cwd?: string | null;
    sessionId?: string;
    onpick?: (item: ComposerContext, replacement?: { from: string; to: string }) => void;
  } = $props();
  const WorkspaceContextDialog = lazyComponent(() => import('./WorkspaceContextDialog.svelte'));
  let pending = $state.raw<{ target: string; request: SourceRequest; from?: string } | null>(null);
  const target = $derived(JSON.stringify([workspaceId, owner, cwd]));
  $effect(() => { if (pending && pending.target !== target) pending = null; });
  export function choose(text?: string): boolean {
    if (!workspaceId || !onpick) return false;
    const request: SourceRequest | null = text === undefined ? { source: 'changes', query: '' } : sourceRequest(text);
    if (!request) return false;
    pending = { target, request, from: text };
    return true;
  }
  function close(): void { pending = null; onfocus?.(); }
  function accept(item: ComposerContext): void {
    if (!pending || pending.target !== target) return;
    const { request, from } = pending;
    onpick?.(item, request.replacement !== undefined && from !== undefined ? { from, to: request.replacement } : undefined);
    close();
  }
  let selectedId = $state<string | null>(null);
  const selected = $derived(context.find((item) => item.id === selectedId));
</script>

{#if context.length}
  <ul class="context-chips" aria-label="Message context" data-testid="runtime-context-chips">
    {#each context as item (item.id)}
      <li class="context-chip" title={item.label}>
        <button type="button" class="btn ghost context-open" aria-label="View context {item.label}" title="View context"
          onclick={() => (selectedId = item.id)}>
          <Icon name={item.id.startsWith('dir:') ? 'folder' : item.id.startsWith('terminal:') ? 'terminal' : item.id.startsWith('browser:') ? 'globe' : /^(recovery|thread):/.test(item.id) ? 'threads' : item.kind === 'diff' ? 'file' : 'comment'} size={12} />
          <span class="ellipsis">{item.label}</span>
        </button>
        <button type="button" class="icon-btn context-remove" aria-label="Remove {item.label}" title="Remove context"
          onclick={() => { onremove(item.id); if (item.id.startsWith('notes:')) reviewNotes.unsend(item.id); onfocus?.(); }}><Icon name="x" size={12} /></button>
      </li>
    {/each}
  </ul>
{/if}

{#if pending && pending.target === target && workspaceId}
  <LazyMount lazy={WorkspaceContextDialog} what="workspace context" variant="compact"
    props={{ workspaceId, sessionId, cwd, context, request: pending.request, onclose: close, onpick: accept }} />
{/if}

{#if selected}
  <Modal title="Message context" width={640} onclose={() => (selectedId = null)}>
    <p class="context-label" dir="auto">{selected.label}</p>
    {#if selected.url}<p class="context-url mono" dir="ltr">{selected.url}</p>{/if}
    <pre class="context-preview" dir="auto">{selected.text}</pre>
  </Modal>
{/if}

<style>
  .context-chips { display: flex; flex-wrap: wrap; gap: 4px; list-style: none; padding: 4px 0; margin: 0; max-block-size: 120px; overflow-y: auto; }
  .context-chip { display: flex; align-items: center; gap: 2px; max-inline-size: 100%; border: 1px solid var(--border); border-radius: var(--radius-m); font-size: var(--fs-s); color: var(--text-dim); }
  .context-chip .ellipsis { min-inline-size: 0; }
  .context-open { min-inline-size: 0; max-inline-size: 100%; }
  .context-label { margin-block: 0 8px; font-size: var(--fs-s); color: var(--text-dim); overflow-wrap: anywhere; }
  .context-url { margin-block: 0 12px; font-size: var(--fs-xs); color: var(--accent-text); overflow-wrap: anywhere; }
  .context-preview { margin: 0; white-space: pre-wrap; overflow-wrap: anywhere; font-family: var(--font-mono); font-size: var(--fs-s); line-height: 1.6; }
  @media (pointer: coarse) { .context-open, .context-remove { min-block-size: 44px; } }
</style>
