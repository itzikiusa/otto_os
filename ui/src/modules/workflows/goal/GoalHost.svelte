<script lang="ts">
  import { auth } from '../../../lib/stores/auth.svelte';
  import { takeStarter } from '../../../lib/firstRun/starter';
  // The Goal form's one mount point (goal.md §3.3), mounted once on the
  // Workflows page. It loads the form on first open, registers ⌘K "New
  // goal…", and opens the form filled from a staged draft (Insights, the
  // Automate guide, an older loop's Continue). Nothing starts until Start goal.
  import { untrack, onMount } from 'svelte';
  import { router } from '../../../lib/router.svelte';
  import { api } from '../../../lib/api/client';
  import type { GoalLoopDetail, Repo } from '../../../lib/api/types';
  import { loadErrorText } from '../../../lib/loadError';
  import { registry } from '../../../lib/commands.svelte';
  import { lazyComponent } from '../../../lib/lazy-component.svelte';
  import { toasts } from '../../../lib/toast.svelte';
  import { takeStagedGoalDraft } from './goalDraft';
  import { goalLauncher } from './goalLauncher.svelte';

  const GoalForm = lazyComponent(() => import('./GoalForm.svelte'));

  let { workspaceId }: { workspaceId: string } = $props();

  $effect(() => {
    if (router.module !== 'workflows') return;
    const id = workspaceId;
    const draft = untrack(() => takeStarter('workflows', auth.me?.id, id));
    if (!draft || !auth.can('workflows', 'edit')) return;
    void import('./goalForm').then(({ emptyFields, setGoal }) => {
      if (!alive || id !== workspaceId || router.module !== 'workflows' || auth.me?.id !== draft.user) return;
      if (goalLauncher.isOpen) {
        toasts.info('A goal is already open', 'Finish that draft and return to Getting started.');
        return;
      }
      const fields = setGoal(emptyFields(), draft.prompt);
      fields.worker.provider = draft.provider;
      goalLauncher.open(fields);
    }).catch(() => toasts.error('Couldn’t load the goal form', 'Return to Getting started and try again.'));
  });

  let alive = true;
  let fromArchive = false;
  function closeForm(started = false) {
    goalLauncher.close();
    if (!fromArchive) return;
    fromArchive = false;
    if (!started) {
      // A touch overlay has its own history entry above the page.
      if (history.state?.ottoSheet) router.replace('loops');
      else router.backTo('loops');
    }
  }
  onMount(() => {
    // Consume the archive shortcut once. A page reload must not launch a
    // second goal or consume another producer's staged handoff.
    if (router.parts[1] === 'runs' && router.parts[2] === 'goal-from-loops') {
      fromArchive = true;
      router.replace('workflows/runs');
      goalLauncher.open();
    }
    const draft = fromArchive ? null : takeStagedGoalDraft();
    if (draft?.loopId) void continueLoop(draft.loopId);
    // A blank draft (the Automate guide's Goal row) opens an empty form.
    // goalForm loads with the form itself (off the Workflows first paint).
    else if (draft) void (draft.prompt ? import('./goalForm').then(({ fromStaged }) => alive && goalLauncher.open(fromStaged(draft))) : goalLauncher.open());
    return () => {
      alive = false;
      goalLauncher.close();
    };
  });

  /** An older loop's "Continue as a goal": the form filled from the loop. A
   *  late answer never replaces a form opened meanwhile (or lands after leaving
   *  Workflows); a failure keeps the handoff on a Retry. */
  async function continueLoop(id: string): Promise<void> {
    const generation = goalLauncher.generation;
    try {
      const [{ fromLoop }, detail, repos] = await Promise.all([
        import('./goalForm'),
        api.get<GoalLoopDetail>(`/goal-loops/${encodeURIComponent(id)}?summary=true`),
        api.get<Repo[]>(`/workspaces/${encodeURIComponent(workspaceId)}/repos`).catch(() => [] as Repo[]),
      ]);
      if (alive && goalLauncher.generation === generation) goalLauncher.open(fromLoop(detail.loop, repos));
    } catch (e) {
      if (alive) toasts.push('error', 'Couldn’t open the loop to continue', loadErrorText(e), 12000, { action: { label: 'Retry', run: () => continueLoop(id) } });
    }
  }

  $effect(() =>
    registry.register('goal', [
      { id: 'workflows.goal', title: 'New goal…', group: 'Workflows', keywords: 'goal loop objective criteria iterate until done budget', run: () => goalLauncher.open() },
    ]),
  );

  $effect(() => {
    if (goalLauncher.isOpen && GoalForm.error) {
      toasts.error('Couldn’t open the goal form', GoalForm.error);
      closeForm();
      GoalForm.retry();
    }
  });
</script>

{#if goalLauncher.isOpen && GoalForm.component}
  {#key goalLauncher.generation}
    <GoalForm.component {workspaceId} initial={goalLauncher.fields} onclose={closeForm} />
  {/key}
{/if}
