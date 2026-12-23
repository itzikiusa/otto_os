<script lang="ts">
  // Lazy-loaded Docs tab for RequestBuilder so GFM/DOMPurify stays out of the
  // default API page and panel closures until the user opens Docs (perf A01).
  import LazyCodeEditor from '../../lib/components/LazyCodeEditor.svelte';
  import { renderMarkdownGfm } from '../../lib/md';

  interface Props {
    docs: string;
    compact: boolean;
    root: string;
    onchange: (value: string) => void;
  }
  let { docs, compact, root, onchange }: Props = $props();

  const docsHtml = $derived(docs.trim() ? renderMarkdownGfm(docs, { breaks: true }) : '');
</script>

<p class="tab-help">Notes for whoever uses this request next, in Markdown. Saved with the request and exported to OpenAPI and Postman.</p>
<div class="docs-pane" class:compact>
  <div class="docs-edit">
    <LazyCodeEditor tokens lsp={false} wrap path="docs.md" content={docs} {root} language="md" readOnly={false} {onchange} />
  </div>
  {#if !compact}
    <div class="docs-preview md-body" aria-label="Docs preview">
      {#if docs.trim()}{@html docsHtml}{:else}<p class="dim-text">The preview appears here.</p>{/if}
    </div>
  {/if}
</div>

<style>
  .tab-help { margin: 0; font-size: var(--fs-s); line-height: 1.45; color: var(--text-dim); }
  .dim-text { font-size: var(--fs-s); color: var(--text-dim); }
  .docs-pane { display: grid; grid-template-columns: minmax(0, 1fr) minmax(0, 1fr); gap: 12px; }
  .docs-pane.compact { grid-template-columns: minmax(0, 1fr); }
  .docs-edit { height: 200px; border: 1px solid var(--border); border-radius: var(--radius-s); overflow: hidden; }
  .docs-preview { height: 200px; overflow: auto; padding: 4px 8px; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface); }
  @container (max-width: 560px) {
    .docs-pane { grid-template-columns: minmax(0, 1fr); }
  }
</style>
