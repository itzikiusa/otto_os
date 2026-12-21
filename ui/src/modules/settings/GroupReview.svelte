<script lang="ts">
  import { onMount } from 'svelte';
  import LoadState from '../../lib/components/LoadState.svelte';
  import Modal from '../../lib/components/Modal.svelte';
  import { accessApi } from '../../lib/api/access';
  import { operationLabel, resourceLabels } from '../../lib/access-options';
  import { redactedTeamReview, type GroupDeletion, type MembershipImpact, type TeamReview } from '../../lib/accessReview';
  import { downloadBlob } from '../../lib/downloadBlob';
  import { loadErrorText } from '../../lib/loadError';
  import type { AccessGroup } from '../../lib/api/types';

  let { group, member, deleting = false, onclose, onapply }: {
    group: AccessGroup;
    deleting?: boolean;
    member: { id: string; add: boolean } | null;
    onclose: () => void;
    onapply: (token: string) => Promise<void>;
  } = $props();

  let impact = $state.raw<MembershipImpact | null>(null);
  let deletion = $state.raw<GroupDeletion | null>(null);
  let review = $state.raw<TeamReview | null>(null);
  let error = $state('');
  let busy = $state(false);
  async function load() {
    error = '';
    try {
      if (deleting) deletion = await accessApi.groupDeletion(group.id);
      else if (member) impact = await accessApi.impact(group.id, member.id, member.add);
      else review = await accessApi.team(group.id);
    } catch (e) {
      error = loadErrorText(e);
    }
  }
  onMount(() => { void load(); });
  async function save() {
    const token = deletion?.token ?? impact?.token;
    if (!token || busy) return;
    busy = true;
    try {
      await onapply(token);
    } catch (e) {
      error = loadErrorText(e);
      impact = null;
      deletion = null;
    } finally {
      busy = false;
    }
  }
  function exportReview(report: TeamReview) {
    const text = JSON.stringify(redactedTeamReview(report), null, 2);
    void downloadBlob(new Blob([text], {type:'application/json'}), 'access-review.json');
  }
</script>

{#snippet changes(report: MembershipImpact)}
  {#each report.targets as target}
    <section>
      <strong>{target.name} · {resourceLabels[target.kind]}</strong>
      {#each target.scopes as scope}
        <div class="scope">
          <span>{scope.other_children ? 'Other and future children' : scope.child ?? 'Whole resource'}</span>
          {#if scope.gained.length}<p class="gained">New access · {scope.gained.map(operationLabel).join(', ')}</p>{/if}
          {#if scope.lost.length}<p class="lost">Access removed · {scope.lost.map(operationLabel).join(', ')}</p>{/if}
          {#if scope.denied.length}<p>Denied after change · {scope.denied.map(operationLabel).join(', ')}</p>{/if}
        </div>
      {:else}
        <p>No operation changes or matching denies.</p>
      {/each}
    </section>
  {:else}
    <p>No enforced rules reference this group.</p>
  {/each}
{/snippet}

<Modal title={deleting ? 'Review group deletion' : member ? 'Review membership change' : 'Team access review'} width={620} {onclose} dismissable={!busy}>
  <div class="report">
    <LoadState what="access review" {error} loading={!impact && !deletion && !review && !error} empty={!impact && !deletion && !review} onretry={load}>
    {#if impact && member}
      <strong>{member.add ? 'Add' : 'Remove'} @{impact.username} {member.add ? 'to' : 'from'} {impact.group}</strong>
      <p>Includes other groups and direct rules. Native permissions and approvals still apply.</p>
      {@render changes(impact)}
    {:else if deletion}
      <strong>Delete {deletion.group}?</strong>
      <p>Members will lose this group’s grants and restrictions. Other groups and direct rules still apply.</p>
      {#each deletion.members as report}
        {@const gains = report.targets.some(t => t.scopes.some(scope => scope.gained.length > 0))}
        <details open={gains || deletion.members.length === 1}>
          <summary>@{report.username} · {report.targets.length} {report.targets.length === 1 ? 'resource' : 'resources'}{gains ? ' · Gains access' : ''}</summary>
          {@render changes(report)}
        </details>
      {:else}
        <p>This group has no members.</p>
      {/each}
    {:else if review}
      <strong>{group.name} · {review.members} members</strong>
      <p>These are the group’s own rules. The export omits names, identifiers, credentials and notes.</p>
      {#each review.rules as rule}
        <section>
          <strong>{rule.name} · {resourceLabels[rule.kind]} · revision {rule.revision}</strong>
          <p>{rule.mode === 'legacy' ? 'Inactive in legacy mode · ' : rule.expired ? 'Expired · ' : ''}
            {rule.effect === 'allow' ? 'Allow' : 'Deny'} · {rule.operations.map(operationLabel).join(', ')}</p>
          <p>{rule.children === null ? 'All current and future children' : `${rule.children} named scopes`}</p>
          {#if rule.delegation.length}<p>May grant · {rule.delegation.map(operationLabel).join(', ')}</p>{/if}
        </section>
      {:else}
        <p>No policy references this group. Removing it would reduce the group count by one and leave governed operations unchanged.</p>
        {#if review.same_members}
          <section>
            <strong>Consider keeping {review.same_members}</strong>
            <p>Before · Both groups have the same {review.members} {review.members === 1 ? 'member' : 'members'}.</p>
            <p>After · Removing {group.name} keeps everyone in {review.same_members}. No one needs to move.</p>
            <p>Close this report and use Delete group to review the current impact before deciding.</p>
          </section>
        {/if}
      {/each}
    {/if}
    </LoadState>
  </div>
  {#snippet footer()}
    <button class="btn" onclick={onclose} disabled={busy}>{member || deleting ? 'Cancel' : 'Close'}</button>
    {#if deletion}
      <button class="btn danger" disabled={busy} onclick={save}>Delete group</button>
    {:else if member && impact}
      <button class="btn primary" disabled={busy} onclick={save}>{member.add ? 'Add member' : 'Remove member'}</button>
    {:else if review}
      <button class="btn primary" onclick={() => review && exportReview(review)}>Export redacted JSON</button>
    {/if}
  {/snippet}
</Modal>

<style>
  .report { display: grid; gap: 10px; overflow-wrap: anywhere; }
  section { border-block-start: 1px solid var(--border); padding-block-start: 12px; }
  summary { cursor: pointer; padding-block: 6px; font-weight: 600; }
  .scope { margin-block-start: 8px; padding-inline-start: 10px; border-inline-start: 2px solid var(--border); }
  p { margin: 0; color: var(--text-dim); font-size: var(--fs-s); line-height: 1.55; }
  .gained { color: var(--success); }
  .lost { color: var(--danger); }
</style>
