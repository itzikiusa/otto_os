<script lang="ts">
  import { tick, untrack } from 'svelte';
  import { workspaceLooks, type WorkspaceLook } from '../../lib/workspaceLooks';
  import { ui } from '../../lib/stores/ui.svelte';
  import { viewport } from '../../lib/stores/viewport.svelte';
  import { radioKey } from '../../lib/radioKey';
  import Icon from '../../lib/components/Icon.svelte';
  import Modal from '../../lib/components/Modal.svelte';

  const examples = ['Threads', 'Files', 'Git', 'Usage'] as const;
  let example = $state<typeof examples[number]>('Threads');
  let phone = $state(untrack(() => viewport.isPhone));
  let dark = $state(untrack(() => ui.resolvedScheme === 'dark'));
  let zoom = $state(false);
  let actualSize = $state(false);
  let gallery = $state<HTMLElement>();
  type Selection = { look: WorkspaceLook; palette: string; corners: string };
  const applied = $derived({ look: ui.look, palette: ui.palette, corners: ui.corners });
  let trial = $state.raw<Selection | null>(null);
  const choice = $derived(trial ?? applied);
  const changed = $derived(choice.look.id !== ui.look.id || choice.palette !== ui.palette || choice.corners !== ui.corners);
  let previous = $state.raw<Selection | null>(null);
  const preview = $derived(`/looks/${choice.look.id}-${example.toLowerCase()}-${phone ? 'phone' : 'desktop'}-${dark ? 'dark' : 'light'}.webp`);
  const phoneReading = $derived(['paper', 'index', 'grid', 'signal'].includes(choice.look.id)
    ? 'Conversation styling changes too.' : 'Desktop navigation stays in the drawer.');

  function select(look: WorkspaceLook): void {
    trial = { ...choice, look };
  }
  function apply(next: Selection, undo = false): void {
    previous = undo ? null : applied;
    ui.setLook(next.look, next.palette, next.corners);
    trial = null;
  }
  function step(by: number): void {
    const n = workspaceLooks.length;
    const current = workspaceLooks.findIndex(l => l.id === choice.look.id);
    select(workspaceLooks[(current + n + by) % n]);
  }
  function key(e: KeyboardEvent): void {
    if (!zoom || e.altKey || e.ctrlKey || e.metaKey || !['ArrowLeft', 'ArrowRight'].includes(e.key)) return;
    e.preventDefault();
    e.stopPropagation();
    const rtl = gallery && getComputedStyle(gallery).direction === 'rtl';
    step((e.key === 'ArrowRight') !== !!rtl ? 1 : -1);
  }
  async function closeZoom(): Promise<void> {
    zoom = false;
    actualSize = false;
    await tick();
    gallery?.querySelector<HTMLButtonElement>('[aria-checked="true"]')?.focus();
  }
</script>

<svelte:window onkeydown={key} />

<section class="looks" aria-labelledby="look-title" bind:this={gallery}>
  <div class="heading">
    <h2 id="look-title">Workspace layout</h2>
    <span class="hint-line" role="status">{changed ? `Previewing ${choice.look.name}` : `In use · ${ui.look.name}`}</span>
  </div>
  <div class="chooser">
    <div class="choices" role="radiogroup" aria-labelledby="look-title">
      {#each workspaceLooks as look (look.id)}
        {@const selected = choice.look.id === look.id}
        <button type="button" role="radio" aria-checked={selected} tabindex={selected ? 0 : -1}
          data-look-choice={look.id} onkeydown={radioKey} onclick={() => select(look)}>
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
        <div class="segmented" role="group" aria-label="Preview device">
          <button class:active={!phone} aria-pressed={!phone} onclick={() => phone = false}>Desktop</button>
          <button class:active={phone} aria-pressed={phone} onclick={() => phone = true}>Phone</button>
        </div>
        <div class="segmented" role="group" aria-label="Preview scheme">
          <button class:active={!dark} aria-pressed={!dark} onclick={() => dark = false}>Light</button>
          <button class:active={dark} aria-pressed={dark} onclick={() => dark = true}>Dark</button>
        </div>
      </div>
      <button class="shot" class:phone aria-label={`Enlarge ${example} preview`} onclick={() => zoom = true}>
        <img src={preview} alt="{example} with {choice.look.name} defaults" />
        <span>Enlarge</span>
      </button>
      <p aria-live="polite"><strong>{choice.look.name}</strong> · {phone ? 'Phone drawer · ' + phoneReading : choice.look.description}</p>
      <p class="hint-line">Examples show sample data and the layout’s default colors and corners. {phone ? 'Phones share the layout colors and keep full-screen navigation.' : 'Preview controls only change the example.'}</p>
      <div class="options">
        <label>Layout palette
          <select class="input" value={choice.palette} onchange={e => trial = { ...choice, palette: e.currentTarget.value }}>
            <option value="">Follow layout</option>
            {#each workspaceLooks as look}<option value={look.id}>{look.name}</option>{/each}
          </select>
        </label>
        <label>Corner style
          <select class="input" value={choice.corners} onchange={e => trial = { ...choice, corners: e.currentTarget.value }}>
            <option value="">Follow layout</option>
            <option value="square">Square</option>
            <option value="soft">Rounded</option>
          </select>
        </label>
      </div>
      <p class="hint-line">Native uses the selected palette. Your accent, backdrop and transparency preferences stay in effect.</p>
      <div class="apply">
        <button class="btn primary" disabled={!changed} onclick={() => apply(choice)}>Apply layout</button>
        {#if changed}
          <button class="btn ghost" onclick={() => trial = null}>Cancel</button>
        {:else if previous}
          <button class="btn" onclick={() => previous && apply(previous, true)}>Undo</button>
        {/if}
      </div>
    </div>
  </div>
</section>

{#if zoom}
  <Modal title={`${choice.look.name} · ${example} · ${phone ? 'Phone' : 'Desktop'} · ${dark ? 'Dark' : 'Light'}`} width={1360} onclose={() => void closeZoom()}>
    <div class="zoom" class:actualSize>
      <img src={preview} alt="{example} with {choice.look.name} defaults" />
    </div>
    {#snippet footer()}
      <button class="btn small" aria-pressed={actualSize} onclick={() => actualSize = !actualSize}>{actualSize ? 'Fit' : 'Actual size'}</button>
      <button class="btn small" onclick={() => step(-1)}><Icon name="chevronLeft" size={14} /> Previous</button>
      <button class="btn small" data-autofocus onclick={() => step(1)}>Next <Icon name="chevronRight" size={14} /></button>
    {/snippet}
  </Modal>
{/if}

<style>
  .looks { container-type: inline-size; margin-block-end: var(--sp-8); }
  .heading, .apply, .example-bar { display: flex; align-items: center; flex-wrap: wrap; gap: var(--sp-3); }
  .heading { justify-content: space-between; margin-block-end: var(--sp-4); }
  h2 { margin: 0; font-size: var(--fs-xl); font-weight: 600; }
  .chooser { display: grid; grid-template-columns: 174px minmax(0, 1fr); align-items: start; gap: var(--sp-6); }
  .choices { display: grid; gap: var(--sp-1); }
  .choices button {
    display: flex; align-items: center; justify-content: space-between; gap: var(--sp-1);
    min-block-size: var(--hit-min); padding: var(--sp-2) 10px; border-radius: var(--radius-m);
    font-size: var(--fs-m); font-weight: 500; color: var(--text); cursor: pointer;
    border: none; background: transparent; text-align: start; min-inline-size: 0;
  }
  .nav-style { display: block; font-size: var(--fs-s); font-weight: 400; color: var(--text-dim); }
  .choices button > span { min-inline-size: 0; overflow-wrap: anywhere; }
  .choices button:hover { background: var(--hover); }
  .choices button[aria-checked="true"] { color: var(--accent-text); background: var(--accent-soft); }
  .choices button:focus-visible { outline: 2px solid var(--accent-text); outline-offset: -2px; }
  .sample { min-inline-size: 0; }
  .example-bar { margin-block-end: var(--sp-4); }
  .segmented { flex-wrap: wrap; }
  .shot {
    display: grid; position: relative; width: 100%; border: 1px solid var(--border);
    border-radius: var(--radius-m); padding: 0; overflow: clip; cursor: zoom-in;
    background: var(--surface-2); aspect-ratio: 1.6; max-block-size: 48dvh;
  }
  .shot.phone { aspect-ratio: auto; block-size: 48dvh; }
  .shot img { width: 100%; height: 100%; position: absolute; inset: 0; object-fit: contain; }
  .shot span {
    position: absolute; inset-block-end: 8px; inset-inline-end: 8px; background: var(--surface);
    color: var(--text); font-size: var(--fs-s); border-radius: var(--radius-s);
    border: 1px solid var(--border); padding: 4px 8px;
  }
  .options { display: grid; gap: var(--sp-4); grid-template-columns: repeat(auto-fit,minmax(min(138px,100%),1fr)); margin-block-start: 12px; }
  .options label { display: grid; gap: 4px; min-inline-size: 0; font-size: var(--fs-s); }
  .options select { min-inline-size: 0; width: 100%; }
  .apply { margin-block-start: 12px; }
  p { margin: var(--sp-3) 0 0; font-size: var(--fs-m); }
  .hint-line { font-size: var(--fs-s); color: var(--text-dim); }
  .zoom { overflow: auto; max-block-size: 70dvh; }
  .zoom img { display: block; max-inline-size: 100%; max-block-size: 70dvh; margin-inline: auto; }
  .zoom.actualSize img { max-inline-size: none; max-block-size: none; }
  @container (max-width: 560px) {
    .chooser { grid-template-columns: minmax(0, 1fr); gap: var(--sp-5); }
    .choices { display: flex; overflow-x: auto; scroll-snap-type: inline proximity; }
    .choices button { flex: none; padding-inline: 10px; min-block-size: 40px; scroll-snap-align: start; }
    .nav-style { display: none; }
    .shot { aspect-ratio: 1.26; min-block-size: 210px; }
    .segmented button { min-block-size: 36px; }
  }
</style>
