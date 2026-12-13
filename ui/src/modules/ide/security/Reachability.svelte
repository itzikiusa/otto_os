<script lang="ts">
  import type { SecurityFinding } from '../../../lib/api/types';
  import { reachLabels, reachState, severityLabel } from './securityViewModel';

  let { finding, onOpen }: {
    finding: SecurityFinding;
    onOpen: (finding: SecurityFinding) => void;
  } = $props();

  const state = $derived(reachState(finding));
  const evidence = $derived(finding.reachability);
  const explanation = {
    unknown: 'This scan supplied no call or flow evidence. Priority stays unchanged.',
    dependency_only: 'The scanner found an affected dependency. A path from your code has not been established.',
    flow_reported: 'The analyzer reported these locations in sequence. Runtime execution depends on the inputs and configuration.',
    called: 'The Go call graph contains a path to the affected symbol in this build.',
    no_call_found: 'The Go symbol scan found no call in this build. Other build tags and dynamic dispatch may differ. Review the upgrade.',
  };
</script>

<details class="reach">
  <summary>
    {reachLabels[state]}
    {#if state === 'no_call_found' && finding.original_severity}
      · {severityLabel(finding.original_severity)} severity → {severityLabel(finding.severity)} priority
    {/if}
    {#if evidence?.steps.length} · {evidence.steps.length} steps{/if}
    {#if evidence?.truncated} · Partial trace{/if}
  </summary>
  <p>{explanation[state]}</p>
  {#if state === 'dependency_only' && finding.package_name?.toLowerCase().includes('log4j')}
    <p>Check the runtime logging provider and bridges. SLF4J can forward messages to Log4j.</p>
  {/if}
  {#if evidence?.steps.length}
    <ol>
      {#each evidence.steps as step, i (i)}
        <li>
          {#if step.path && step.line}
            {@const path = step.path}
            {@const line = step.line}
            <button type="button" dir="ltr" onclick={() => onOpen({ ...finding, path, line, end_line: line })}>{path}:{line}</button>
          {:else}
            <code dir="ltr">{step.symbol}</code>
          {/if}
        </li>
      {/each}
    </ol>
  {/if}
</details>

<style>
  .reach { color: var(--text-dim); font-size: var(--fs-s); min-width: 0; overflow-wrap: anywhere; }
  summary { cursor: pointer; color: var(--accent-text); width: fit-content; padding-block: 4px; }
  p, ol { margin-block: 4px; }
  ol { padding-inline-start: 24px; }
  li { padding-block: 2px; }
  button { border: 0; background: transparent; padding: 4px 0; font: inherit; font-family: var(--font-mono); color: var(--accent-text); cursor: pointer; text-align: start; overflow-wrap: anywhere; max-width: 100%; }
  button:hover { text-decoration: underline; }
</style>
