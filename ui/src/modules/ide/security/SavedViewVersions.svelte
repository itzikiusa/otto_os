<script lang="ts">
  import { formatDateTime } from '../../../lib/intlCache';
  import { tick, untrack } from 'svelte';
  import Modal from '../../../lib/components/Modal.svelte';
  import { confirmer } from '../../../lib/confirm.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import type { SecurityFinding, SecuritySeverity } from '../../../lib/api/types';
  import type { reviewState } from './securityReportActions';
  import { describeRule, previewMatches, previewText, readRules, reviewRuleFile, type ReviewRule } from './reviewRules';
  import { forgetVersion, matchingVersion, readArchive, snapshot } from './reviewViewVersions';

  let { projectId, rules, findings, reviews, hidden, restore, onclose }: {
    projectId: string;
    rules: ReviewRule[];
    findings: readonly SecurityFinding[];
    reviews: ReturnType<typeof reviewState>;
    hidden: readonly SecuritySeverity[];
    restore: (rules: ReviewRule[]) => string;
    onclose: () => void;
  } = $props();

  let archive = $state.raw(untrack(() => readArchive(projectId)));
  let selected = $state<number>();
  const current = $derived(archive && matchingVersion(archive, rules));
  const viewing = $derived(archive?.versions.find(v => v.number === selected) ?? archive?.versions[0]);
  let error = $state('');
  let selector = $state<HTMLSelectElement>();
  let alive = true;
  $effect(() => { alive = true; return () => { alive = false; }; });

  function unchanged() {
    if (!alive) return false;
    if (JSON.stringify(readArchive(projectId)) !== JSON.stringify(archive) ||
      JSON.stringify(reviewRuleFile(readRules(projectId))) !== JSON.stringify(reviewRuleFile(rules))) {
      error = 'Another window changed these views. Reopen Security to see the latest version.';
      return false;
    }
    return true;
  }

  function update(next: ReturnType<typeof readArchive>) {
    if (!next) {
      error = 'Couldn’t update versions on this device. Check local storage and try again.';
      return false;
    }
    archive = next;
    error = '';
    return true;
  }

  async function save() {
    if (!archive || !unchanged()) return;
    const next = snapshot(projectId, archive, rules);
    if (!update(next)) return;
    selected = next?.versions[0]?.number;
    await tick();
    selector?.focus();
    toasts.success('Version saved on this device');
  }

  async function replace() {
    const version = viewing;
    if (!version || !archive || !unchanged()) return;
    const saveFirst = rules.length > 0 && !current;
    if (!await confirmer.ask(
      (saveFirst ? 'Otto will save the current views as a separate version first. ' : '') +
      'This replaces this project’s saved views on this device. The displayed rows and review decisions stay unchanged.',
      { title: `Restore version ${version.number}?`, confirmLabel: 'Restore' },
    ) || !unchanged()) return;
    if (saveFirst && !update(snapshot(projectId, archive, rules))) return;
    error = restore(version.file.rules);
    if (!error) {
      onclose();
      toasts.success('Saved views restored');
    }
  }

  async function remove() {
    const version = viewing;
    if (!version || !archive || !await confirmer.ask('The current saved views stay unchanged. You cannot undo this deletion.', {
      title: `Delete version ${version.number}?`, confirmLabel: 'Delete', danger: true,
    }) || !unchanged()) return;
    if (update(forgetVersion(projectId, archive, version.number))) {
      selected = undefined;
      await tick();
      selector?.focus();
    }
  }
</script>

<Modal title="Saved view versions" width={580} {onclose}>
  <div class="versions">
    <p>Versions keep the view names and conditions for this project on this device, even after a view is deleted. Counts use the report open now.</p>
    {#if archive}
      <div class="actions">
        {#if current}
          <strong>Current views match version {current.number}</strong>
        {:else if rules.length}
          <button type="button" class="btn small" onclick={save}>Save current version</button>
        {:else}
          <span>Save a view to start a new version.</span>
        {/if}
      </div>
      {#if viewing}
        <label>Preview version
          <select bind:this={selector} value={viewing.number} onchange={e => selected = Number(e.currentTarget.value)}>
            {#each archive.versions as version (version.number)}
              <option value={version.number}>Version {version.number} · {formatDateTime(version.at)}</option>
            {/each}
          </select>
        </label>
        <ul aria-label="Views in this version">
          {#each viewing.file.rules as rule (rule.name)}
            <li>
              <strong dir="auto">{rule.name}</strong>
              <span dir="auto">{describeRule(rule)}</span>
              <span>{previewText(rule, previewMatches(rule, findings, reviews, hidden))}</span>
            </li>
          {/each}
        </ul>
        <div class="actions">
          <button type="button" class="btn small ghost" onclick={remove}>Delete version…</button>
          <button type="button" class="btn small" disabled={viewing === current} onclick={replace}>Restore version…</button>
        </div>
      {:else}
        <p>No versions saved yet.</p>
      {/if}
    {:else}
      <p>Saved versions couldn’t be read. Your current views are still available. Export them before repairing local storage.</p>
    {/if}
    <span class="error" role="alert">{error}</span>
  </div>
</Modal>

<style>
  .versions, label, li { display: grid; gap: var(--sp-2); min-width: 0; overflow-wrap: anywhere; }
  .versions { gap: var(--sp-3); }
  p, ul { margin: 0; }
  p, li span { color: var(--text-dim); }
  ul { padding: 0; list-style: none; }
  li { padding-block: var(--sp-2); border-block-end: 1px solid var(--border); }
  select { min-inline-size: 0; max-inline-size: 100%; }
  .actions { display: flex; align-items: center; justify-content: space-between; flex-wrap: wrap; gap: var(--sp-2); }
  .error { color: var(--danger); }
</style>
