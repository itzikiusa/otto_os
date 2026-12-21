<script lang="ts">
  // The one render-error boundary for a module page. A throw while rendering
  // (or in an effect of) the wrapped page shows an inline "This page hit an
  // error" pane instead of leaving the content area blank, so the sidebar and
  // the rest of the shell stay usable. `resetKey` (the route's page key)
  // remounts the boundary — and so clears the error — on navigation.
  //
  //   <PageErrorBoundary resetKey={pageKey}><Page /></PageErrorBoundary>
  import type { Snippet } from 'svelte';
  import EmptyState from './EmptyState.svelte';
  import { copyText } from '../clipboard';

  interface Props {
    /** Changes on route change; a new key drops a caught error. */
    resetKey?: string;
    children?: Snippet;
  }
  let { resetKey = '', children }: Props = $props();

  function describe(error: unknown): string {
    if (error instanceof Error) return `${error.name}: ${error.message}${error.stack ? `\n${error.stack}` : ''}`;
    return String(error);
  }

  function onerror(error: unknown): void {
    console.error(`[PageErrorBoundary] page "${resetKey}" failed to render`, error);
  }
</script>

{#key resetKey}
  <svelte:boundary {onerror}>
    {@render children?.()}
    {#snippet failed(error, reset)}
      <div class="page-error" data-testid="page-error-boundary">
        <EmptyState variant="page" tone="error" icon="warning" title="This page hit an error" body="Something went wrong while showing this page. The rest of Otto still works." headingLevel={2}>
          <div class="actions">
            <button class="btn primary" onclick={() => location.reload()}>Reload page</button>
            <button class="btn" onclick={reset}>Try again</button>
            <button class="btn" onclick={() => void copyText(`${resetKey}\n${describe(error)}`)}>Copy details</button>
          </div>
        </EmptyState>
      </div>
    {/snippet}
  </svelte:boundary>
{/key}

<style>
  .page-error {
    display: flex;
    flex: 1;
    min-block-size: 0;
    align-items: center;
    justify-content: center;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    justify-content: center;
  }
</style>
