<script lang="ts">
  import { dateInput } from '../accessReview';
  import type { AccessRule } from '../api/types';

  let { rule, onupdate }: {
    rule: AccessRule;
    onupdate: (changes: NonNullable<AccessRule['metadata']>) => void;
  } = $props();
  const metadata = $derived(rule.metadata);
  const temporary = $derived(!!metadata?.expires_at);
  const manages = $derived(rule.grantable_operations.length > 0 || rule.operations.includes('manage_access'));
</script>

<details>
  <summary>
    {rule.effect === 'allow' ? 'Expiration and review' : 'Exception review'}
    {#if metadata?.expires_at} · Expires {new Date(metadata.expires_at).toLocaleString()}{/if}
    {#if metadata?.review_on} · Review {metadata.review_on}{/if}
  </summary>
  {#if rule.effect === 'allow'}
    <label>Expires at (local time)
      <input class="input" type="datetime-local" value={dateInput(metadata?.expires_at)} disabled={manages && !temporary}
        onchange={(e) => onupdate({expires_at: e.currentTarget.value ? new Date(e.currentTarget.value).toISOString() : null})}/>
    </label>
    {#if manages}
      <p>Temporary grants cannot include access management or delegation.</p>
    {:else if temporary}
      <p>Expiry blocks later governed calls. Already dispatched work, detached shells and direct clients may continue. Reconnect external clients and rotate independent credentials separately.</p>
    {/if}
  {/if}
  {#if rule.effect === 'deny' && rule.operations.includes('change_execute')}
    <label class="freeze">
      <input type="checkbox" checked={!!metadata?.change_freeze} onchange={(e) => onupdate({change_freeze: e.currentTarget.checked})} />
      Flag blocked approvals as a change freeze
    </label>
    <p>The deny stays active until removed, including after the review date.</p>
  {/if}
  <label>Review date
    <input class="input" type="date" value={metadata?.review_on ?? ''} onchange={(e) => onupdate({review_on: e.currentTarget.value || null})} />
  </label>
  <label>Exception note
    <textarea class="input" maxlength="500" rows="2" dir="auto" placeholder="Why is this rule needed?" value={metadata?.note ?? ''} oninput={(e) => onupdate({note: e.currentTarget.value || null})}></textarea>
  </label>
  <p>Resource administrators can read this note. Omit credentials. The review date is a reminder only.</p>
</details>
<style>
  summary { cursor: pointer; }
  details { font-size: var(--fs-s); }
  label { display: grid; gap: 4px; margin-block-start: 8px; }
  .freeze { display: flex; align-items: center; }
  input, textarea { max-inline-size: 100%; min-inline-size: 0; }
  p { color: var(--text-dim); margin: 6px 0; line-height: 1.5; }
</style>
