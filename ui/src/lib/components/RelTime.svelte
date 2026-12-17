<script lang="ts">
  // A timestamp as people read it: relative ("3m ago", "in 14h") with the exact
  // local time on hover and the machine value in `datetime`. Ticks with the
  // shared clock (stores/now.svelte.ts). Never render a raw ISO string.
  import { rel } from '../stores/now.svelte';

  const REL_FULL_FMT = new Intl.DateTimeFormat(undefined, {
    year: 'numeric',
    month: 'numeric',
    day: 'numeric',
    hour: 'numeric',
    minute: '2-digit',
    second: '2-digit',
  });

  interface Props {
    iso: string | number | null | undefined;
    /** Shown when `iso` is missing/unparseable. */
    fallback?: string;
    class?: string;
  }
  let { iso, fallback = '—', class: klass = '' }: Props = $props();

  const ms = $derived(iso == null || iso === '' ? NaN : typeof iso === 'number' ? iso : Date.parse(iso));
  const valid = $derived(Number.isFinite(ms) && ms > 0);
  const dt = $derived(valid ? new Date(ms) : null);
  const isoAttr = $derived(dt && !Number.isNaN(dt.getTime()) ? dt.toISOString() : '');
  const fullTitle = $derived(dt && !Number.isNaN(dt.getTime()) ? REL_FULL_FMT.format(dt) : '');
</script>

{#if valid && isoAttr}
  <time class={klass} datetime={isoAttr} title={fullTitle}>{rel(ms)}</time>
{:else}
  <span class={klass}>{fallback}</span>
{/if}
