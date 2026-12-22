<script lang="ts">
  // The base branch: the repository's branches, or any name typed. A folder
  // that is not registered yet has no branch list, so the name is typed.
  import { onDestroy } from 'svelte';
  import { api } from '../../../lib/api/client';
  import type { BranchInfo } from '../../../lib/api/types';
  import { latestOnly } from '../../../lib/latest';
  import { loadErrorText } from '../../../lib/loadError';
  import PickerButton from './PickerButton.svelte';
  import PickerPopover from './PickerPopover.svelte';
  import type { PickerRow } from './pickerModel';

  interface Props {
    /** The registered repository, or null (then the name is typed). */
    repoId: string | null;
    /** '' = the current branch. */
    value: string;
    /** What '' means here ("The repository’s current branch"). */
    fallback: string;
    disabled?: boolean;
    onchange: (v: string) => void;
  }
  let { repoId, value, fallback, disabled = false, onchange }: Props = $props();

  let open = $state(false);
  let q = $state('');
  let branches = $state.raw<BranchInfo[]>([]);
  let loading = $state(false);
  let error = $state<string | null>(null);
  let button = $state<HTMLButtonElement>();
  const loads = latestOnly();
  onDestroy(() => loads.cancel());

  async function load(id: string): Promise<void> {
    const t = loads.begin();
    loading = true;
    error = null;
    try {
      const r = await api.get<BranchInfo[]>(`/repos/${encodeURIComponent(id)}/branches`, t.signal);
      if (t.current) branches = r;
    } catch (e) {
      if (t.current) error = `Couldn’t load the branches. ${loadErrorText(e)}`;
    } finally {
      if (t.current) loading = false;
    }
  }
  $effect(() => {
    branches = [];
    if (repoId) void load(repoId);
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
      ...(typed && !branches.some((b) => b.name === typed) ? [{ id: `use:${typed}`, group: 'Other', title: `Use “${typed}”`, detail: 'A branch, tag or commit. It must exist, or the item fails before it starts', value: typed }] : []),
    ];
  });
</script>

{#if repoId}
  <PickerButton bind:el={button} label="Base branch" title={value || fallback} icon="branch" placeholder={!value} {open} {disabled} testid="factory-base" onclick={() => { open = !open; q = ''; }} />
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
      onretry={() => repoId && void load(repoId)}
      emptyText="No branches. Type a name to use it."
      note={error ?? (matching > MOST ? `Showing ${MOST} of ${matching.toLocaleString('en-US')} branches. Type to narrow the list.` : null)}
      onquery={(v) => (q = v)}
      onpick={(r) => { open = false; onchange(r.value); }}
      onclose={() => (open = false)}
      testid="factory-base-list"
    />
  {/if}
{:else}
  <input class="input bp-free" dir="ltr" aria-label="Base branch" placeholder={fallback} {value} {disabled} data-testid="factory-base-text" oninput={(e) => onchange(e.currentTarget.value)} />
{/if}

<style>
  .bp-free {
    block-size: 32px;
    inline-size: 100%;
  }
</style>
