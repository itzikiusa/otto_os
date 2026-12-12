<script lang="ts">
  import type { PlanArtifact, ProviderGoal } from '../../../lib/api/types';
  import GoalSummary from '../../../lib/components/GoalSummary.svelte';
  import { formatCount, formatSeconds } from '../../../lib/metric-format';

  let { goal, provider, plan, waiting }: {
    goal: ProviderGoal;
    provider: string;
    plan: PlanArtifact | null | undefined;
    waiting: string | null;
  } = $props();

  const words = new Map([
    ['active', 'Active'], ['paused', 'Paused'], ['complete', 'Complete'],
    ['blocked', 'Blocked'], ['budgetLimited', 'Budget reached'], ['usageLimited', 'Usage limit'],
  ]);
  const current = $derived(goal.status === 'active' ? plan?.steps.find((step) => step.status === 'running')?.text : null);
  const metrics = $derived([
    goal.tokens_used != null ? `${formatCount(goal.tokens_used)} tokens used` : null,
    goal.token_budget != null ? `${formatCount(goal.token_budget)} token budget` : null,
    goal.time_used_seconds != null ? formatSeconds(goal.time_used_seconds) : null,
  ].filter(Boolean).join(' · '));
</script>

<GoalSummary name="{provider} goal" status={words.get(goal.status) ?? 'Status unavailable'}
  objective={goal.objective} progress={current ?? metrics}
  detail={current ? metrics : !metrics ? 'No progress reported by the provider.' : null} {waiting} />
