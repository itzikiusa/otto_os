<script lang="ts">
  import { explainRules } from '../accessReview';
  import { operationLabel, resourceLabels } from '../access-options';
  import type { AccessPolicy, AccessSubjects, EffectiveAccess } from '../api/types';

  let { result, subjects, policy, op, ownUsername }: {
    result: EffectiveAccess;
    subjects?: AccessSubjects;
    policy?: AccessPolicy;
    ownUsername?: string;
    op: string;
  } = $props();
  const decision = $derived(result.operations[op]);
  const username = $derived(ownUsername ?? subjects?.users.find(u => u.id === result.user_id)?.username ?? 'Unavailable user');
  const labels: Record<string, string> = {
    explicit_deny: 'A matching deny overrides all grants.',
    discover_required: 'Discovery is required for this scope.',
    no_matching_allow: 'No active grant covers this operation.',
    user_disabled: 'This user is disabled.',
    legacy_access: 'Legacy feature permissions apply.',
    explicit_allow: 'A matching rule allows this operation.',
    read_only: 'This profile blocks writes, even with confirmation.',
    root: 'Root has resource access.',
  };
</script>

{#if decision}
  <div class="result">
    <strong class:allowed={decision.allowed}>@{username} · {decision.allowed ? 'Allowed' : 'Denied'}</strong>
    <p>{labels[decision.reason] ?? decision.reason}</p>
    {#if policy && subjects}{#each explainRules(decision, policy.rules, subjects) as match}<p>{match}</p>{/each}{/if}
    {#if !decision.allowed}
      <details>
        <summary>Draft access request</summary>
        <textarea class="input" dir="auto" aria-label="Access request draft" rows="5" value={`Please review access for @${username}.\n${resourceLabels[policy?.kind ?? result.kind]} · ${policy?.resource_id ?? result.resource_id}\nScope · ${result.child ?? 'Whole resource'}\nOperation · ${operationLabel(op)}\nReason for request · `}></textarea>
        <p>Edit and copy this draft. Nothing is sent.</p>
      </details>
    {/if}
  </div>
{/if}
<style>
  .result { flex: 1 1 220px; min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-s); }
  p { margin: 4px 0; line-height: 1.4; color: var(--text-dim); }
  .allowed { color: var(--success); }
  summary { color: var(--accent-text); cursor: pointer; }
  textarea { inline-size: 100%; box-sizing: border-box; resize: vertical; margin-block-start: 6px; }
</style>
