<script lang="ts" module>
  import type { ResponseSnapshot } from './responseDiff';
  import type { ResponseRule } from './responseChecks';
  // The baseline owns the rules. Replacing a pin or closing its tab releases them.
  const savedRules = new WeakMap<ResponseSnapshot, ResponseRule[]>();
</script>

<script lang="ts">
  import { tick, untrack } from 'svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { apiClient } from '../../lib/stores/apiClient.svelte';
  import { safeJsonParseResult } from '../../lib/safeJson';
  import { toasts } from '../../lib/toast.svelte';
  import JsonTree from './JsonTree.svelte';
  import { copyApiText } from './copyApiText';
  import { evalJsonPath } from './responseSearch';
  import { evaluateContract, generateResponseTests, incompleteBody, valueKind } from './responseChecks';
  import { redactedExcerpt } from './responseDiff';
  import { formatResponseTextSize } from './responseKind';

  interface Props {
    current: ResponseSnapshot;
    pinned: ResponseSnapshot | null;
    redact: boolean;
    onclose: () => void;
    onscripts?: () => void;
  }
  let { current, pinned, redact, onclose, onscripts }: Props = $props();
  const baseline = $derived(!redact && pinned ? pinned : current);
  const source = $derived(safeJsonParseResult(baseline.body));
  let rules = $state.raw<ResponseRule[]>(untrack(() => savedRules.get(baseline) ?? []));
  let query = $state('');
  let checked = $state(false);
  let outcome: HTMLDivElement;
  async function checkFields(): Promise<void> {
    checked = true;
    await tick();
    outcome?.scrollIntoView({ block: 'nearest' });
  }
  const selected = $derived(new Set(rules.map(rule => rule.path)));
  const script = $derived(!redact && source.ok && !incompleteBody(baseline) ? generateResponseTests(source.value, rules) : '');
  const excerpt = $derived(redact && rules.length && !incompleteBody(current)
    ? redactedExcerpt(current.body, rules.map(r => r.path)) : null);
  const report = $derived(checked ? evaluateContract(baseline, current, rules) : null);
  const lines = $derived(new Map(report?.lines.map(line => [line.path, line])));

  function update(next: ResponseRule[]): void {
    checked = false;
    rules = next;
    if (!redact && pinned) savedRules.set(pinned, next);
  }
  function toggle(path: string): void {
    update(selected.has(path) ? rules.filter(r => r.path !== path) : [...rules, { path, mode: 'required' }]);
  }
  function changeRule(path: string, mode: ResponseRule['mode']): void {
    update(rules.map(r => r.path === path ? { path, mode } : r));
  }
  function appendTests(): void {
    if (!script) return;
    const draft = apiClient.draft;
    apiClient.draft = { ...draft, post_response_script: [draft.post_response_script?.trimEnd(), script].filter(Boolean).join('\n\n') };
    onclose();
    onscripts?.();
    toasts.success('Added field checks to Scripts', 'Save the request to keep the checks.');
  }
</script>

<Modal title={redact ? 'Redact response fields' : 'Response contract'} {onclose} width={720}>
  <div class="fields">
    <div bind:this={outcome} class="result" class:failed={report?.result === 'Failed'} class:passed={report?.result === 'Passed'} aria-live="polite">
      {#if report}<strong>{report.result}</strong> {report.reason}{/if}
    </div>
    {#if incompleteBody(baseline)}
      <p>Inconclusive · Only {formatResponseTextSize(baseline.body)} of text available. Use a complete response.</p>
    {:else if !source.ok}
      <p>Choose a response with a valid JSON body.</p>
    {:else}
      <p>{redact ? 'Select fields to replace with [REDACTED]. Review the preview before copying. Other fields remain visible.'
        : pinned ? 'Select fields from the pinned response to check their presence and type. These rules stay with this pin.'
        : 'Select fields to check their presence and type. Pin the response to reuse these rules.'}</p>
      <input class="input" dir="auto" type="search" placeholder="Find a key or value…" aria-label="Find response fields" bind:value={query} />
      <div class="tree"><JsonTree value={source.value} {query} {selected} onselectpath={toggle} /></div>
      {#if redact}
        {#if excerpt}
          <strong>Clipboard preview · Response body only</strong>
          <pre dir="ltr">{excerpt}</pre>
        {:else if rules.length}
          <p>The selection could not be redacted within the preview limit. Nothing can be copied.</p>
        {/if}
      {:else}
        {#each rules as rule (rule.path)}
          {@const line = lines.get(rule.path)}
          <div class="rule">
            <code dir="ltr">{rule.path}</code>
            <span>{valueKind(evalJsonPath(source.value, rule.path))}</span>
            <select class="input" aria-label={`Check ${rule.path}`} value={rule.mode}
              onchange={(event) => changeRule(rule.path, event.currentTarget.value as ResponseRule['mode'])}>
              <option value="required">Required</option>
              <option value="optional">Optional</option>
              <option value="ignore">Ignore</option>
            </select>
            {#if line}
              <span class="outcome" class:passed={line.outcome === 'Passed'} class:failed={line.outcome === 'Failed'}>{line.outcome}{line.outcome === 'Failed' ? ` · got ${line.actual}` : ''}</span>
            {/if}
          </div>
        {/each}
        <p>Current response · {formatResponseTextSize(current.body)} of text{incompleteBody(current) ? ' · Truncated. Checks are inconclusive.' : ''}</p>
        {#if script}
          <details>
            <summary>Preview generated post-response script</summary>
            <pre dir="ltr">{script}</pre>
          </details>
        {/if}
      {/if}
    {/if}
  </div>
  {#snippet footer()}
    <button class="btn" onclick={onclose}>Close</button>
    {#if redact}
      <button class="btn primary" disabled={!excerpt} onclick={() => excerpt && void copyApiText(excerpt, 'redacted response')}>Copy redacted body</button>
    {:else}
      {#if apiClient.draft.kind === 'http'}
        <button class="btn" disabled={!script || apiClient.sending || apiClient.draft.post_response_script?.includes(script)} onclick={appendTests}>Add to Scripts</button>
      {/if}
      <button class="btn primary" disabled={!script} onclick={checkFields}>Check response</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .fields { display: grid; gap: 10px; grid-template-columns: minmax(0, 1fr); font-size: var(--fs-s); }
  p { margin: 0; line-height: 1.5; }
  .tree, pre { max-block-size: 28dvh; overflow: auto; border-radius: var(--radius-s); background: var(--surface-2); }
  pre { margin: 0; padding: 8px; user-select: text; }
  .rule { display: flex; gap: 8px; flex-wrap: wrap; align-items: center; }
  code { flex: 1 1 160px; overflow-wrap: anywhere; user-select: text; }
  .rule select { inline-size: auto; }
  .result:empty { display: none; }
  .result { padding: 8px; border-radius: var(--radius-s); background: var(--surface-2); }
  .result.passed { background: var(--success-soft); }
  .result.failed { background: var(--danger-soft); }
  .outcome { flex: 0 0 92px; color: var(--text-dim); }
  .passed { color: var(--success); }
  .failed { color: var(--danger); }
  @media (max-width: 640px) {
    code { flex-basis: 100%; }
    .rule { border-block-end: 1px solid var(--separator); padding-block-end: 6px; }
    .rule select { min-block-size: 36px; }
    .outcome { margin-inline-start: auto; text-align: end; }
  }
</style>
