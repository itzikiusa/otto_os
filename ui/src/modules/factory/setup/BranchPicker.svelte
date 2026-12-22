<script lang="ts">
  // The base branch: the repository's branches, or any name typed. Where the
  // daemon can't list them, the name is typed.
  import { onDestroy } from 'svelte';
  import { api } from '../../../lib/api/client';
  import { listFactoryBranches } from '../../../lib/api/factory';
  import type { BranchInfo } from '../../../lib/api/types';
  import { latestOnly } from '../../../lib/latest';
  import { loadErrorText } from '../../../lib/loadError';
  import PickerButton from './PickerButton.svelte';
  import PickerPopover from './PickerPopover.svelte';
  import type { PickerRow } from './pickerModel';

  interface Props {
    workspaceId: string;
    /** The registered repository, or null (then by its folder). */
    repoId: string | null;
    /** The repository's folder; null = none chosen yet. */
    path: string | null;
    /** '' = the current branch. */
    value: string;
    /** What '' means here ("The repository’s current branch"). */
    fallback: string;
    disabled?: boolean;
    /** The id of what is wrong with the name, shown under it. */
    describedby?: string;
    onchange: (v: string) => void;
  }
  let { workspaceId, repoId, path, value, fallback, disabled = false, describedby, onchange }: Props = $props();

  let open = $state(false);
  let q = $state('');
  let branches = $state.raw<BranchInfo[]>([]);
  let loading = $state(false);
  let error = $state<string | null>(null);
  /** No list for this folder: the name is typed. */
  let unlisted = $state(false);
  let button = $state<HTMLButtonElement>();
  const loads = latestOnly();
  onDestroy(() => loads.cancel());

  async function load(): Promise<void> {
    if (!repoId && !path) return;
    const t = loads.begin();
    loading = true;
    error = null;
    try {
      const r = repoId ? await api.get<BranchInfo[]>(`/repos/${encodeURIComponent(repoId)}/branches`, t.signal) : await listFactoryBranches(workspaceId, path!, t.signal);
      if (t.current) branches = r;
    } catch (e) {
      if (t.current && !repoId) unlisted = true;
      else if (t.current) error = `Couldn’t load the branches. ${loadErrorText(e)}`;
    } finally {
      if (t.current) loading = false;
    }
  }
  $effect(() => {
    branches = [];
    unlisted = false;
    if (repoId || path) void load();
    else loads.cancel();
  });

  const MOST = 200;
  const matching = $derived(branches.filter((b) => b.name.toLowerCase().includes(q.trim().toLowerCase())).length);
  const rows = $derived.by((): PickerRow<string>[] => {
    const w = q.trim().toLowerCase();
    const current = branches.find((b) => b.is_current)?.name;
    const all = branches.filter((b) => b.name.toLowerCase().includes(w));
    // An exact name first, then the current branch; a repository can hold thousands.
    const rank = (b: BranchInfo): number => (b.name.toLowerCase() === w ? 0 : b.is_current ? 1 : b.name === value ? 2 : 3);
    const hits = [...all].sort((a, b) => rank(a) - rank(b)).slice(0, MOST);
    const typed = q.trim();
    return [
      ...(w ? [] : [{ id: '', group: 'Default', title: fallback, detail: current ? `Now ${current}` : null, value: '' }]),
      ...hits.map((b) => ({ id: b.name, group: 'Branches', title: b.name, meta: b.is_current ? 'Current' : null, value: b.name })),
      ...(typed && !branches.some((b) => b.name === typed) ? [{ id: `use:${typed}`, group: 'Other', title: `Use “${typed}”`, detail: 'A branch that is in the repository or on its origin', value: typed }] : []),
    ];
  });
</script>

{#if !unlisted}
  <PickerButton bind:el={button} label="Base branch" title={value || fallback} icon="branch" placeholder={!value} {open} {disabled} {describedby} testid="factory-base" onclick={() => { open = !open; q = ''; }} />
  {#if open && button}
    <PickerPopover
      anchor={button}
      label="Branches"
      placeholder="Search or type a branch"
      {rows}
      query={q}
      selectedId={value}
      {loading}
      error={rows.length ? null : error}
      onretry={() => void load()}
      emptyText="No branches. Type a name to use it."
      note={error ?? (matching > MOST ? `Showing ${MOST} of ${matching.toLocaleString('en-US')} branches. Type to narrow the list.` : null)}
      onquery={(v) => (q = v)}
      onpick={(r) => { open = false; onchange(r.value); }}
      onclose={() => (open = false)}
      testid="factory-base-list"
    />
  {/if}
{:else}
  <input class="input bp-free" class:bad={!!describedby} dir="ltr" aria-invalid={!!describedby} aria-describedby={describedby} aria-label="Base branch" placeholder={fallback} {value} {disabled} data-testid="factory-base-text" oninput={(e) => onchange(e.currentTarget.value)} />
{/if}

<style>
  .bp-free {
    block-size: 32px;
    inline-size: 100%;
  }
  .bp-free.bad {
    border-color: var(--danger);
  }
</style>
