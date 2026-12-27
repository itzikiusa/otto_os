<script lang="ts">
  // The live numbers of the connection. Beside the picture, not in a dialog: a
  // dialog would take the picture off the screen.
  import Icon from '../../../lib/components/Icon.svelte';
  import type { OpenComputer } from './computers.svelte';
  import { pathWord } from './model';

  let { room, onclose }: { room: OpenComputer; onclose: () => void } = $props();

  const ms = (n: number): string => (n > 0 ? `${Math.round(n)} ms` : '–');
  const rows = $derived.by((): [string, string, string][] => {
    const s = room.stats, h = room.state;
    return [
      ['Frames per second', s ? String(Math.round(s.fps)) : '–', 'A still screen sends none, so the number drops while nothing moves.'],
      ['Delay', s ? ms(s.delay_ms) : '–', 'From that screen to this one.'],
      ['Slowest 5%', s ? ms(s.slow_ms) : '–', 'The delay of the slowest pictures.'],
      ['Network', s ? ms(s.link_ms) : '–', 'There and back between the two Macs.'],
      ['Data', s ? `${s.mbps.toFixed(1)} Mbit/s` : '–', ''],
      ['Lost', s ? `${(s.loss * 100).toFixed(1)}%` : '–', 'Packets that did not arrive the first time.'],
      ['Picture', h?.width ? `${h.width} × ${h.height}` : '–', 'In pixels, as it was sent.'],
      ['Video', h?.encoder || '–', ''],
      ['Connection', pathWord(room.path) || '–', 'Direct: straight between the two Macs. Relayed: through a Tailscale server.'],
    ];
  });
</script>

<aside aria-labelledby="computer-details" data-testid="computer-details">
  <header>
    <h2 id="computer-details">Details</h2>
    <button type="button" class="icon-btn" aria-label="Close details" title="Close details" onclick={onclose}><Icon name="x" size={14} /></button>
  </header>
  <dl>
    {#each rows as [name, value, about] (name)}
      <div title={about || undefined}><dt>{name}</dt><dd>{value}</dd></div>
    {/each}
  </dl>
</aside>

<style>
  aside { flex: none; inline-size: 232px; overflow-y: auto; border-inline-start: 1px solid var(--separator); background: var(--surface); }
  header { display: flex; align-items: center; justify-content: space-between; padding-block: var(--sp-4); padding-inline: var(--sp-6) var(--sp-4); }
  h2 { margin: 0; font-size: var(--fs-s); font-weight: 600; }
  dl { margin: 0; padding-inline: var(--sp-6); }
  dl div { display: flex; justify-content: space-between; gap: var(--sp-4); padding-block: var(--sp-3); border-block-start: 1px solid var(--separator); font-size: var(--fs-s); }
  dt { color: var(--text-dim); }
  dd { margin: 0; text-align: end; font-variant-numeric: tabular-nums; overflow-wrap: anywhere; min-inline-size: 0; }
</style>
