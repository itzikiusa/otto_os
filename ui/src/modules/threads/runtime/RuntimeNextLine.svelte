<script lang="ts">
  // What the NEXT message will do, with its Cancel — "Next message continues
  // on Codex" / "Next message continues on Codex · Work" (an armed provider or
  // account switch, providerSwitch.ts) or "Next message starts fresh" — one
  // line above the composer, never folded (banners.ts).
  import { announceShown } from '../../../lib/announce.svelte';
  import { armedSwitchLine } from './providerSwitch';

  let { provider, accountLabel = null, oncancel }: { provider: string | null; accountLabel?: string | null; oncancel: () => void } = $props();
  const text = $derived(provider ? `${armedSwitchLine(provider, accountLabel)} with recent history` : 'Next message starts fresh');
</script>

<div class="rt-fresh" data-testid={provider ? 'runtime-switch-notice' : 'runtime-fresh-notice'} use:announceShown={text}>
  <span>{text}</span>
  <button type="button" class="btn small ghost" onclick={oncancel}>Cancel</button>
</div>

<style>
  .rt-fresh {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  .rt-fresh span { min-inline-size: 0; overflow-wrap: anywhere; }
</style>
