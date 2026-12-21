<script lang="ts">
  import { progress, revision, type Criterion } from '../lib/workspaceTasksDetails';
  import type { WorkspaceTask } from '../lib/workspaceTasks';
  import { allowed } from './taskDestinations';

  let { task, save }: { task: WorkspaceTask; save: (rows: Criterion[]) => Promise<boolean> } = $props();
  const rows = $derived(task.details?.criteria ?? []);
  const links = $derived(task.links.filter(l => l.uid && allowed(l.kind)));
  const blank = (): Criterion => ({ text: '', code: '', check: '', passed: false, pr: '', build: '', revision: '', deployed: '', ready: 0, total: 0 });
  let edit = $state<number | null>(null);
  let row = $state<Criterion>(blank());
  const problem = $derived(!row.text.trim() ? 'Enter a requirement.'
    : [row.revision, row.deployed].some(v => v && !revision(v)) ? 'Use a commit SHA of 7–64 hexadecimal characters.'
    : !Number.isInteger(row.ready) || !Number.isInteger(row.total) || row.ready < 0 || row.total < row.ready ? 'Review the replica counts.'
    : row.passed && !row.check.trim() ? 'Name the passing check.' : '');
  async function submit() {
    if (problem || edit === null) return;
    const next = [...rows];
    next[edit] = { ...row, text: row.text.trim(), check: row.check.trim() };
    if (await save(next)) edit = null;
  }
</script>

<details>
  <summary>Requirements and verification ({rows.length})</summary>
  <p>Record evidence you checked yourself. Deployment requires an observed revision and replica counts.</p>
  {#each rows as r, i}
    {@const result = progress(r, links)}
    <div class="criterion">
      <strong>{r.text}</strong>
      <div>{[r.code, r.pr, r.build].map(id => links.find(l => l.uid === id)?.label ?? 'Missing link').join(' → ')}</div>
      <div class:warning={!result.checked}>{r.check || 'Missing check'}{r.check ? r.passed ? ' · Passed' : ' · Pending' : ''}</div>
      <div>{result.verified ? 'Build verified manually' : 'Build unverified'} · {r.revision || 'Unknown revision'}</div>
      <div>{result.deployed}{r.deployed ? ' · ' + r.deployed + ' · ' + r.ready + '/' + r.total + ' ready' : ''}</div>
      <button class="btn small" disabled={edit !== null} onclick={() => { row = { ...r }; edit = i; }}>Edit evidence</button>
    </div>
  {/each}
  {#if edit === null}
    <button class="btn" onclick={() => { edit = rows.length; row = blank(); }}>Add requirement</button>
  {:else}
    <div class="fields">
      <label class="full">Issue requirement<input dir="auto" class="input" maxlength="512" bind:value={row.text} /></label>
      <label>Code
        <select class="input" bind:value={row.code}>
          <option value="">Unlinked</option>
          {#each links as l}{#if l.kind === 'ide' || l.kind === 'git' && l.tab === 'graph'}<option value={l.uid}>{l.label}</option>{/if}{/each}
        </select>
      </label>
      <label>Pull request
        <select class="input" bind:value={row.pr}>
          <option value="">Unlinked</option>
          {#each links as l}{#if l.kind === 'git' && l.tab === 'pr'}<option value={l.uid}>{l.label}</option>{/if}{/each}
        </select>
      </label>
      <label>Check<input dir="auto" class="input" maxlength="512" bind:value={row.check} /></label>
      <label class="pass"><input type="checkbox" bind:checked={row.passed} /> Check passed</label>
      <label>Build
        <select class="input" bind:value={row.build}>
          <option value="">Unlinked</option>
          {#each links as l}{#if l.kind === 'ci'}<option value={l.uid}>{l.label}</option>{/if}{/each}
        </select>
      </label>
      <label>Built revision<input dir="ltr" class="input" bind:value={row.revision} /></label>
      <label class="full">Observed deployment revision<input dir="ltr" class="input" bind:value={row.deployed} /></label>
      <label>Replicas ready<input type="number" min="0" class="input" bind:value={row.ready} /></label>
      <label>Replicas expected<input type="number" min="0" class="input" bind:value={row.total} /></label>
    </div>
    <p class="warning">{problem}</p>
    <button class="btn" disabled={!!problem} onclick={() => void submit()}>Save evidence</button>
    <button class="btn ghost" onclick={() => edit = null}>Cancel</button>
  {/if}
</details>

<style>
  details { border-block-start: 1px solid var(--border); padding-block: 10px; overflow-wrap: anywhere; }
  summary { cursor: pointer; }
  p, .criterion { color: var(--text-dim); font-size: var(--fs-s); }
  .criterion { padding-block: 8px; display: grid; gap: 4px; justify-items: start; }
  strong { color: var(--text); }
  .warning { color: var(--warning); }
  .fields { display: grid; grid-template-columns: repeat(auto-fit, minmax(min(100%, 190px), 1fr)); gap: 8px; }
  label { display: grid; gap: 4px; min-width: 0; }
  .full { grid-column: 1 / -1; }
  .pass { display: flex; align-items: center; }
  input:not([type="checkbox"]), select { width: 100%; min-width: 0; }
  @media (max-width: 640px) { summary, button, input:not([type="checkbox"]), select { min-height: 36px; } }
</style>
