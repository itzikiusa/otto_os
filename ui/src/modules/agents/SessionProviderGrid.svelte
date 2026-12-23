<script lang="ts">
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon from '../../lib/components/ProviderIcon.svelte';
  import { harnessLabel, providerReadiness, providerSubtitle } from '../../lib/providers';

  interface Props {
    providers: string[];
    provider: string;
    defaultProvider: string;
    kind: 'terminal' | 'chat';
    maxCount: number;
    countOf: (p: string) => number;
    bump: (p: string, delta: number) => void;
    selectProvider: (p: string) => void;
    onProviderKeydown: (event: KeyboardEvent) => void;
    gridEl: HTMLDivElement | null;
    cardEls: HTMLButtonElement[];
  }
  let {
    providers, provider, defaultProvider, kind, maxCount, countOf, bump, selectProvider,
    onProviderKeydown, gridEl = $bindable(), cardEls = $bindable(),
  }: Props = $props();
  // A saved provider can disappear. Expose a keyboard entry point without
  // silently selecting a different destination for the first message.
  const tabStop = $derived(providers.includes(provider) && providerReadiness(provider).available
    ? provider : providers.find(p => providerReadiness(p).available));
</script>

<div
  bind:this={gridEl}
  class="provider-grid"
  role="radiogroup"
  tabindex="-1"
  aria-labelledby="ns-provider-label"
  onkeydown={onProviderKeydown}
>
  {#each providers as p, i (p)}
    <div class="provider-card" role="none" class:selected={countOf(p) > 0} class:primary={provider === p}>
      <button
        bind:this={cardEls[i]}
        class="card-main"
        role="radio"
        aria-checked={provider === p}
        disabled={!providerReadiness(p).available}
        title={providerReadiness(p).message}
        tabindex={tabStop === p ? 0 : -1}
        onclick={() => selectProvider(p)}
      >
        <span class="provider-name">
          <ProviderIcon provider={p} size={14} />
          <span>{harnessLabel(p)}</span>
          {#if p === defaultProvider}<span class="default-badge">Default</span>{/if}
        </span>
        <span class="provider-desc">
          {providerSubtitle(p)}
        </span>
      </button>
      <div class="count-ctl" role="group" id={`ns-steppers-${i}`} aria-label={`${p} sessions`} style:display={kind === 'chat' ? 'none' : null}>
        <button
          type="button"
          class="cbtn"
          disabled={countOf(p) === 0}
          aria-label={`One less ${p} session`}
          title={`One less ${p} session`}
          onclick={() => bump(p, -1)}
        ><Icon name="minus" size={12} /></button>
        <span class="count" class:zero={countOf(p) === 0} aria-hidden="true">{countOf(p)}</span>
        <button
          type="button"
          class="cbtn"
          disabled={countOf(p) >= maxCount || !providerReadiness(p).available}
          aria-label={`One more ${p} session`}
          title={`One more ${p} session`}
          onclick={() => bump(p, 1)}
        ><Icon name="plus" size={12} /></button>
      </div>
    </div>
  {/each}
</div>
<!-- The radiogroup must own radios only (VoiceOver listed the ± buttons
     among the choices: "radio group, 12 items"). Each card's stepper stays
     in the card visually but is reparented here in the accessibility tree,
     a sibling group outside the radiogroup. -->
<div role="group" aria-label="Sessions per provider" aria-owns={providers.map((_, i) => `ns-steppers-${i}`).join(' ')}></div>

<style>
  .provider-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(124px, 1fr)); gap: 8px; }
  .provider-grid:focus { outline: none; }
  .provider-card { display: flex; flex-direction: column; border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface-2); transition: border-color var(--dur-fast) ease-out, background var(--dur-fast) ease-out; }
  .card-main { flex: 1; display: flex; flex-direction: column; align-items: flex-start; gap: 2px; padding: 10px 12px 6px; background: none; border: none; border-radius: var(--radius-m) var(--radius-m) 0 0; color: inherit; font: inherit; cursor: pointer; text-align: start; }
  .card-main:hover { background: color-mix(in srgb, var(--surface-2) 70%, var(--surface)); }
  .provider-card.selected { border-color: var(--accent); background: var(--accent-soft); }
  .provider-card.primary { box-shadow: 0 0 0 1px var(--accent) inset; }
  .count-ctl { display: flex; align-items: center; justify-content: flex-end; gap: 2px; padding: 0 6px 6px; }
  .cbtn { width: 20px; height: 20px; display: flex; align-items: center; justify-content: center; padding: 0; border: 1px solid var(--border); border-radius: var(--radius-s); background: var(--surface); color: var(--text-dim); font: inherit; font-size: var(--fs-m); line-height: 1; cursor: pointer; }
  .cbtn:hover:not(:disabled) { color: var(--text); border-color: var(--accent); }
  .cbtn:disabled { opacity: var(--disabled-opacity); cursor: default; }
  @media (pointer: coarse), (max-width: 640px) {
    .cbtn { width: 44px; height: 44px; font-size: var(--fs-l); }
  }
  .count { min-width: 18px; text-align: center; font-size: var(--fs-s); font-weight: 600; font-variant-numeric: tabular-nums; }
  .count.zero { color: var(--text-dim); font-weight: 400; }
  .provider-name, .provider-desc { max-inline-size: 100%; overflow-wrap: anywhere; }
  .provider-name { font-size: var(--fs-m); font-weight: 600; display: flex; flex-wrap: wrap; align-items: center; gap: 4px; }
  .default-badge { font-size: var(--fs-xs); font-weight: 500; padding: 1px 4px; border-radius: var(--radius-s); background: var(--accent-soft); color: var(--accent-text); }
  .provider-desc { font-size: var(--fs-xs); color: var(--text-dim); }
</style>
