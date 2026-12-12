<script lang="ts">
  import { workspaceLooks } from '../../lib/workspaceLooks';
  import { ui } from '../../lib/stores/ui.svelte';
  import { radioKey } from '../../lib/radioKey';
  import Icon from '../../lib/components/Icon.svelte';

  const examples = ['Threads', 'Files', 'Git', 'Usage'] as const;
  let example = $state<typeof examples[number]>('Threads');
  let preview = $derived(`/looks/${ui.look.id}-${example.toLowerCase()}.webp`);
</script>

<section class="looks" aria-labelledby="look-title">
  <h2 id="look-title">Workspace layout</h2>
  <div class="chooser">
    <div class="choices" role="radiogroup" aria-labelledby="look-title">
      {#each workspaceLooks as look (look.id)}
        {@const selected = ui.look.id === look.id}
        <button type="button" role="radio" aria-checked={selected} tabindex={selected ? 0 : -1}
          data-look-choice={look.id} onkeydown={radioKey} onclick={() => ui.setLook(look)}>
          <span>{look.name}<span class="nav-style">{look.description.split(' · ')[0]}</span></span>
          {#if selected}<Icon name="check" size={14} />{/if}
        </button>
      {/each}
    </div>
    <div class="sample">
      <div class="example-bar">
        <div class="segmented" role="group" aria-label="Preview page">
          {#each examples as page}
            <button type="button" class:active={example === page} aria-pressed={example === page}
              onclick={() => example = page}>{page}</button>
          {/each}
        </div>
      </div>
      <img src={preview} width="1200" height="750" alt="{example} with {ui.look.name} navigation, example data" />
      <p aria-live="polite"><strong>{ui.look.name}</strong> · {ui.look.description}</p>
      <p class="hint-line">Desktop examples use sample data. Phones keep the navigation drawer. Theme and accent settings apply separately.</p>
    </div>
  </div>
</section>

<style>
  .looks { container-type: inline-size; margin-block-end: var(--sp-8); }
  h2 { margin: 0 0 var(--sp-5); font-size: var(--fs-xl); font-weight: 600; }
  .chooser { display: grid; grid-template-columns: 174px minmax(0, 1fr); align-items: start; gap: var(--sp-6); }
  .choices { display: grid; gap: var(--sp-1); }
  .choices button {
    display: flex; align-items: center; justify-content: space-between; gap: var(--sp-1);
    min-block-size: var(--hit-min); padding-inline: 10px; border-radius: var(--radius-m);
    font-size: var(--fs-m); font-weight: 500; color: var(--text); cursor: pointer;
    border: none; background: transparent;
  }
  .nav-style { display: block; font-size: var(--fs-s); font-weight: 400; color: var(--text-dim); }
  .choices button { text-align: start; padding-block: var(--sp-2); min-inline-size: 0; }
  .choices button > span { min-inline-size: 0; overflow-wrap: anywhere; }
  .choices button:hover { background: var(--hover); }
  .choices button[aria-checked="true"] { color: var(--accent-text); background: var(--accent-soft); }
  .choices button:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .sample { min-inline-size: 0; }
  .example-bar { display: flex; margin-block-end: var(--sp-4); }
  .segmented { flex-wrap: wrap; }
  img {
    display: block; inline-size: 100%; block-size: auto; background: var(--surface-2);
    border: 1px solid var(--border); border-radius: var(--radius-m);
  }
  p { margin: var(--sp-4) 0 0; font-size: var(--fs-m); }
  .hint-line { font-size: var(--fs-s); color: var(--text-dim); }
  @container (max-width: 560px) {
    .chooser { grid-template-columns: minmax(0, 1fr); gap: var(--sp-5); }
    .choices { grid-template-columns: repeat(auto-fit, minmax(118px, 1fr)); }
    .choices button { padding-inline: 6px; }
  }
</style>
