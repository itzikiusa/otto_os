<script lang="ts">
  // The Macro Expansion dock tab (rc.7 should #7): rust-analyzer's recursive expansion
  // of the macro at the caret, read-only, with a Copy. State: ideMacroExpansion.svelte.ts.
  import { copyWithToast } from '../../../lib/clipboard';
  import EmptyState from '../../../lib/components/EmptyState.svelte';
  import Icon from '../../../lib/components/Icon.svelte';
  import LazyCodeEditor from '../../../lib/components/LazyCodeEditor.svelte';
  import { ide } from '../ideStore.svelte';
  import { ideMacroExpansion as mx } from './ideMacroExpansion.svelte';

  const where = $derived(mx.path ? `${ide.relativePath(mx.path)}:${mx.line}` : '');
</script>

<div class="mx-root" data-testid="ide-macro-panel">
  {#if mx.expansion}
    <header class="mx-bar">
      <code class="mx-name">{mx.name}</code>
      <button type="button" class="mx-where" title="Go to the macro call" onclick={() => void ide.openFile(mx.path, { line: mx.line })}>{where}</button>
      <span class="mx-gap"></span>
      <button type="button" class="btn small ghost" onclick={() => void copyWithToast(mx.expansion, 'Copied the expansion')} data-testid="ide-macro-copy">
        <Icon name="copy" size={12} /> Copy
      </button>
    </header>
    <div class="mx-body" data-testid="ide-macro-expansion">
      <LazyCodeEditor lsp={false} path="expansion.rs" content={mx.expansion} root="" language="rust" readOnly={true} />
    </div>
  {:else}
    <EmptyState headingLevel={3} icon="code" title="Expand a Rust macro" body="In a .rs file, put the caret on a macro call or a derive’s name and choose Expand Macro Recursively from the editor’s ⋯ menu." />
  {/if}
</div>

<style>
  .mx-root { display: flex; flex-direction: column; flex: 1; min-block-size: 0; background: var(--surface); }
  .mx-bar { display: flex; align-items: center; gap: 8px; padding: 4px 8px; border-block-end: 1px solid var(--border); min-inline-size: 0; }
  .mx-name { font-family: var(--font-mono); font-size: var(--fs-s); font-weight: 600; color: var(--accent-text); }
  .mx-where {
    min-inline-size: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; border: 0; background: none; padding: 0;
    font-family: var(--font-mono); font-size: var(--fs-xs); color: var(--text-dim); cursor: pointer;
  }
  .mx-where:hover { color: var(--accent-text); text-decoration: underline; }
  .mx-gap { flex: 1; }
  .mx-body { display: flex; flex-direction: column; flex: 1; min-block-size: 0; overflow: hidden; }
</style>
