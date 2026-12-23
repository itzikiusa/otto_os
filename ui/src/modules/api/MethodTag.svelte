<script module lang="ts">
  const SHORT: Record<string, string> = { DELETE: 'DEL', OPTIONS: 'OPT', RABBITMQ: 'RMQ', ACTIVEMQ: 'AMQ' };
  /** The word the tag shows (long ones shortened to fit the column) —
   *  also what a list's ⌘F `findText` should use for this cell. */
  export function methodWord(method: string): string {
    const m = (method || 'GET').toUpperCase();
    return SHORT[m] ?? m;
  }
</script>

<script lang="ts">
  // The HTTP method as a small mono word, toned by what it does (read /
  // create / change / destroy — see methodTone). The word itself is the
  // signal; colour only reinforces it.
  import { methodTone } from '../../lib/api/apiVars';

  interface Props {
    method: string;
    /** Fixed-width column in lists so names line up. */
    fixed?: boolean;
    /** The coloured word alone, no fill: dense one-line rows and tabs. */
    plain?: boolean;
  }
  let { method, fixed = false, plain = false }: Props = $props();
  const m = $derived((method || 'GET').toUpperCase());
</script>

<span class="mtag {methodTone(m)}" class:fixed class:plain>{methodWord(m)}</span>

<style>
  .mtag {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding-inline: 4px;
    border-radius: var(--radius-s);
    font-family: var(--font-mono);
    font-size: var(--fs-xs);
    font-weight: 600;
    font-variant-numeric: tabular-nums;
    letter-spacing: .06em;
    color: var(--text-dim);
    background: var(--surface-2);
    flex-shrink: 0;
  }
  .fixed {
    inline-size: 38px;
  }
  .get { color: var(--success); background: var(--success-soft); }
  .post { color: var(--info); background: var(--info-soft); }
  .put { color: var(--warning); background: var(--warning-soft); }
  .delete { color: var(--danger); background: var(--danger-soft); }
  .plain { padding: 0; background: none; letter-spacing: 0; }
  .plain.fixed { justify-content: flex-end; }
  /* On a selected row's accent tint the soft fill takes the word below 4.5:1. */
  :global(.selected) .mtag:not(.plain) { background: var(--surface); }
</style>
