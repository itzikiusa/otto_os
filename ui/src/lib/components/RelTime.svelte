<script lang="ts">
  // A timestamp as people read it: relative ("3m ago", "in 14h") with the exact
  // local time on hover and the machine value in `datetime`. Ticks with the
  // shared clock (stores/now.svelte.ts). Never render a raw ISO string.
  import { rel } from '../stores/now.svelte';
  import { fmtLocalDateTime } from '../dateFmt';

  interface Props {
    iso: string | number | null | undefined;
    /** Shown when `iso` is missing/unparseable. */
    fallback?: string;
    class?: string;
    /** "3 min ago" instead of "3m ago". */
    long?: boolean;
  }
  let { iso, fallback = '—', class: klass = '', long = false }: Props = $props();

  const ms = $derived(iso == null || iso === '' ? NaN : typeof iso === 'number' ? iso : Date.parse(iso));
  const valid = $derived(Number.isFinite(ms) && ms > 0);
  const dt = $derived(valid ? new Date(ms) : null);
  const isoAttr = $derived(dt && !Number.isNaN(dt.getTime()) ? dt.toISOString() : '');
  const fullTitle = $derived(dt && !Number.isNaN(dt.getTime()) ? fmtLocalDateTime(dt) : '');
</script>

{#if valid && isoAttr}
  <time class={klass} datetime={isoAttr} title={fullTitle}>{rel(ms, { long })}</time>
{:else}
  <span class={klass}>{fallback}</span>
{/if}
