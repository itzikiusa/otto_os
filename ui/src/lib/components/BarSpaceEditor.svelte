<script lang="ts">
  import ModelPicker from './ModelPicker.svelte';
  import { agentProviders, defaultAgentProvider } from '../providers';
  import { spaceLabel } from '../floatingBar';
  import { barStore } from '../stores/bar.svelte';

  let { workspaceList, done }: { workspaceList: readonly {id:string; name:string}[]; done: () => void } = $props();
  const spaceIdx = $derived(barStore.state.active);
  const space = $derived(barStore.active);
  const provider = $derived(space.provider || defaultAgentProvider());

  function providerName(p: string): string {
    return p === '' ? 'Default' : p.charAt(0).toUpperCase() + p.slice(1);
  }

</script>

<section class="editor" aria-labelledby="fb-space-title">
  <header class="ed-head">
    <span class="sp-num">{spaceLabel(spaceIdx)}</span>
    <h2 id="fb-space-title">Space settings</h2>
    <span class="grow"></span>
    <button class="btn small" onclick={done}>Done</button>
  </header>
  <div class="ed-grid">
    <label class="ed-field">
      <span>Name</span>
      <input dir="auto"
        class="input"
        value={space.name}
        maxlength="24"
        onchange={(e) => barStore.patchSpace(spaceIdx, { name: e.currentTarget.value.trim() || space.name })}
      />
    </label>
    <label class="ed-field">
      <span>Workspace</span>
      <select
        class="input"
        value={space.workspaceId ?? ''}
        onchange={(e) => barStore.patchSpace(spaceIdx, { workspaceId: e.currentTarget.value || null })}
      >
        <option value="">Follow Otto (selected workspace)</option>
        {#each workspaceList as w (w.id)}
          <option value={w.id}>{w.name}</option>
        {/each}
      </select>
    </label>
    <label class="ed-field">
      <span>Agent</span>
      <select
        class="input"
        value={space.provider}
        onchange={(e) => barStore.patchSpace(spaceIdx, { provider: e.currentTarget.value, model: '' })}
      >
        <option value="">Default ({providerName(defaultAgentProvider())})</option>
        {#each agentProviders() as p (p)}
          <option value={p}>{providerName(p)}</option>
        {/each}
      </select>
    </label>
    <div class="ed-model">
      <ModelPicker
        id="fb-space-model"
        {provider}
        value={space.model}
        onchange={(m) => barStore.patchSpace(spaceIdx, { model: m })}
        hint="Kept with this space for its assistant thread; Ask Otto plans with the orchestrator today."
      />
    </div>
  </div>
  <footer class="ed-foot">
    <span class="dim">Spaces live on this Mac. ⌃1–⌃4 switch.</span>
    <span class="grow"></span>
    <button
      class="btn small"
      disabled={space.thread.length === 0}
      onclick={() => barStore.clearThread(spaceIdx)}
    >Clear thread</button>
  </footer>
</section>
<style>
  /* ── space editor ─────────────────────────────────────────────────────── */
  .editor {
    display: flex;
    flex-direction: column;
    gap: 12px;
    padding: 4px 6px 2px;
  }
  .ed-head {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .ed-head h2 {
    margin: 0;
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .ed-grid {
    display: grid;
    grid-template-columns: repeat(2, minmax(0, 1fr));
    gap: 12px;
    align-items: start;
  }
  .ed-field {
    display: flex;
    flex-direction: column;
    gap: 4px;
    min-width: 0;
    font-size: var(--fs-s);
    font-weight: 500;
    color: var(--text-dim);
  }
  .ed-field :global(.input) {
    width: 100%;
    min-width: 0;
  }
  @media (max-width: 640px) {
    .ed-grid {
      grid-template-columns: minmax(0, 1fr);
    }
  }
  .ed-foot {
    display: flex;
    align-items: center;
    gap: 8px;
    font-size: var(--fs-xs);
  }
  .dim {
    color: var(--text-dim);
  }
  .grow { flex: 1; }
  .ed-foot { flex-wrap: wrap; }
  .sp-num { font-size: var(--fs-xs); color: var(--text-dim); }
</style>
