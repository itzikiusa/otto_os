<script lang="ts">
  // A checklist row's lifecycle stage: one colour token per stage, a dot that
  // pulses while agents work on it, and the stage's label.
  import { STAGES, type CheckLifecycle } from './checkLifecycle';

  let { life, testid }: { life: CheckLifecycle; testid?: string } = $props();
</script>

<span class="stage" class:live={STAGES[life.stage].live} data-stage={life.stage} data-testid={testid}>{life.label}</span>

<style>
  .stage {
    --stage: var(--text-dim);
    display: inline-flex;
    align-items: center;
    gap: 4px;
    margin-inline-end: 6px;
    font-weight: 600;
    color: var(--stage);
  }
  .stage::before {
    content: '';
    flex: none;
    inline-size: 7px;
    block-size: 7px;
    border-radius: 50%;
    background: var(--stage);
  }
  .live::before {
    animation: otto-pulse 1.4s ease-in-out infinite;
  }
  @media (prefers-reduced-motion: reduce) {
    .live::before {
      animation: none;
    }
  }
  [data-stage='implementing'] {
    --stage: var(--info);
  }
  [data-stage='implemented'] {
    --stage: var(--text);
  }
  [data-stage='verifying'] {
    --stage: var(--cat-4);
  }
  [data-stage='verified'] {
    --stage: var(--success);
  }
  [data-stage='failed'] {
    --stage: var(--danger);
  }
  [data-stage='reopened'] {
    --stage: var(--warning);
  }
  [data-stage='in_review'] {
    --stage: var(--cat-6);
  }
  [data-stage='reviewed'] {
    --stage: var(--cat-3);
  }
  [data-stage='needs_you'] {
    --stage: var(--accent-text);
  }
</style>
