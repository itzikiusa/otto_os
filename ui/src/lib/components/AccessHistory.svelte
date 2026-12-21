<script lang="ts">
  import type { AccessHistory, AccessSubjects, AccessRule } from '../api/types';
  import { filterHistory, suggestedScope, subjectName } from '../accessReview';
  let { events, subjects, rules }: {
    events: AccessHistory[];
    subjects: AccessSubjects;
    rules: AccessRule[];
  } = $props();
  let user = $state('');
  let session = $state<string | null>('');
  const names = $derived(new Map(subjects.users.map(actor =>
    [actor.id, `${actor.display_name} (@${actor.username})`] as const,
  )));
  const outcomes: Record<string, string> = {
    auto_approved: 'Automatically approved', approved: 'Approved', denied: 'Denied',
    allowed: 'Allowed', pending_approval: 'Awaiting approval', error: 'Failed',
  };
  const sessions = $derived([...new Set(events.flatMap(e => e.session_id ? [e.session_id] : []))]);
  const visible = $derived(filterHistory(events, user, session));
  const proposedDenied = $derived(visible.filter(e => !e.would_allow).length);
  const suggestions = $derived(rules.map((rule, i) => ({
    title: `Rule ${i + 1} · ${subjectName(rule, subjects)}`,
    scope: rule.children?.join(', ') ?? 'All current and future tools',
    children: suggestedScope(rule, events),
  })).filter(item => item.children.length));
</script>

<details>
  <summary>Replay recent tool calls · {events.length}</summary>
  <p>Latest 200 outbound calls in 30 days. The simulation checks resource rules using current memberships. Other approval and native checks still apply.</p>
  {#if suggestions.length}
    <h4>Narrower scopes to review</h4>
    <p>Based on successful, still permitted calls across all sessions. Infrequent work may need additional tools. Other grants may still allow access.</p>
    {#each suggestions as suggestion}
      <p><strong>{suggestion.title}</strong> · {suggestion.children.join(', ')}</p>
      <p>Current selection · {suggestion.scope}</p>
    {/each}
  {:else}
    <p>No narrower scope identified. Suggestions need a direct user grant for tool calls without delegation and at least one successful call still permitted.</p>
  {/if}
  <div class="filters">
    <label>Initiating user
      <select class="input" bind:value={user}>
        <option value="">All users</option>
        {#each subjects.users as actor}<option value={actor.id}>{names.get(actor.id)}</option>{/each}
      </select>
    </label>
    <label>Agent session
      <select class="input" bind:value={session}>
        <option value="">All sessions</option>
        {#if events.some(e => e.session_id === null)}<option value={null}>No recorded agent</option>{/if}
        {#each sessions as id}<option value={id}>{id}</option>{/each}
      </select>
    </label>
  </div>
  <p role="status">{visible.length} of {events.length} calls · Proposed rules would deny {proposedDenied}</p>
  <div class="events">
    {#each visible as event}
      <div>
        <strong>{event.tool}</strong> · {names.get(event.user_id) ?? 'Unavailable user'}
        <p>{new Date(event.at).toLocaleString()} · {event.session_id ?? 'No recorded agent'}</p>
        <p>Recorded decision · {outcomes[event.decision] ?? event.decision}
          {#if !event.succeeded && ['approved', 'auto_approved', 'allowed'].includes(event.decision)} · No successful result{/if}
          · Proposed access · {event.would_allow ? 'Allowed' : 'Denied'}</p>
      </div>
    {:else}
      <p>No recorded calls match these filters.</p>
    {/each}
  </div>
</details>
<style>
  summary { cursor: pointer; }
  details { font-size: var(--fs-s); overflow-wrap: anywhere; }
  p { color: var(--text-dim); margin-block: 4px; }
  .filters { display: flex; gap: 8px; flex-wrap: wrap; margin-block: 10px; }
  label { min-inline-size: 0; flex: 1 1 160px; }
  select { max-inline-size: 100%; }
  .events { max-block-size: 40vh; overflow-y: auto; }
  .events > div { padding-block: 8px; border-block-start: 1px solid var(--border); }
</style>
