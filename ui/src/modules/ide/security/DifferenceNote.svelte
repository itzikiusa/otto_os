<script lang="ts">
  import { causes, documented, newNote, type DifferenceNote } from './comparisonNotes';
  let { note, onchange }: { note?: DifferenceNote; onchange: (n: DifferenceNote) => void } = $props();
  const draft = $derived(note ?? newNote());
  function update(field: keyof DifferenceNote, value: string) {
    onchange({ ...draft, [field]: value });
  }
</script>

<details>
  <summary>{documented(draft) ? causes[draft.reason] + ' · Documented' : 'Unresolved'} · {note ? 'Edit note' : 'Explain difference'}</summary>
  <div class="fields">
    <label>Possible reason
      <select class="input" value={draft.reason} onchange={e => update('reason', e.currentTarget.value)}>
        {#each Object.entries(causes) as [key, label]}<option value={key}>{label}</option>{/each}
      </select>
    </label>
    <label>Explanation
      <textarea dir="auto" class="grow input" style:--min-rows={3} maxlength="800" value={draft.explanation}
        oninput={e => update('explanation', e.currentTarget.value)}></textarea>
    </label>
    <label>Supporting evidence
      <input dir="auto" class="input" maxlength="400" placeholder="Report reference or decision ID" value={draft.evidence}
        oninput={e => update('evidence', e.currentTarget.value)} />
    </label>
    <label>Follow-up owner (optional)
      <input dir="auto" class="input" maxlength="120" value={draft.owner} oninput={e => update('owner', e.currentTarget.value)} />
    </label>
    <small>{documented(draft) ? 'Documented by a reviewer. No finding status changed.' : 'A difference stays unresolved until you give a reason, explanation and evidence.'}</small>
  </div>
</details>

<style>
  summary { cursor: pointer; color: var(--accent-text); padding-block: var(--sp-2); }
  .fields, label { display: grid; gap: var(--sp-2); min-inline-size: 0; }
  .fields :is(input, textarea, select) { inline-size: 100%; min-inline-size: 0; }
  textarea { resize: vertical; }
  small { font-size: var(--fs-s); color: var(--text-dim); }
</style>
