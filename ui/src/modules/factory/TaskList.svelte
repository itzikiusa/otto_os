<script lang="ts">
  // The run's tasks. On Plan, everything a person approves: what the task
  // does, its files and what has to pass. On Build (`brief`), where each one
  // is. A task that goes again says which attempt it is on and why.
  import StatusGlyph from '../../lib/components/StatusGlyph.svelte';
  import { agentTitle } from '../../lib/components/run/runFormat';
  import { harnessLabel } from '../../lib/providerRegistry';
  import Markdown from '../agents/conversation/Markdown.svelte'; // ui-guards: allow — shared chat markdown
  import type { FactoryCheck, FactoryItemDetail, FactoryTask, FlowRunSnapshot } from '../../lib/api/types';
  import { attemptLine, expected, taskAttempt } from './factoryRun';

  let { item, run = null, brief = false }: { item: Pick<FactoryItemDetail, 'plan' | 'checks'>; run?: FlowRunSnapshot | null; brief?: boolean } = $props();
  const TASK: Record<FactoryTask['status'], { word: string; glyph: 'success' | 'failed' | 'running' | 'queued' | 'needs' | 'idle'; tone: string }> = {
    pending: { word: 'Not started', glyph: 'queued', tone: '' },
    running: { word: 'Working', glyph: 'running', tone: '' },
    done: { word: 'Done', glyph: 'success', tone: 'success' },
    failed: { word: 'Failed', glyph: 'failed', tone: 'danger' },
    blocked: { word: 'Blocked', glyph: 'needs', tone: 'warning' },
    skipped: { word: 'Skipped', glyph: 'idle', tone: '' },
  };
  /** Who has the task: nobody before it starts (the daemon then says "lead"). */
  const who = (t: FactoryTask): string =>
    t.status === 'pending' && t.owner === 'lead' ? '' : [agentTitle(t.owner), t.provider && harnessLabel(t.provider)].filter(Boolean).join(' · ');
  const about = (t: FactoryTask): string => run?.tasks.find((x) => x.id === t.id)?.description?.trim() ?? '';
  const proves = (t: FactoryTask): FactoryCheck[] => item.checks.filter((c) => c.task_ids.length === 1 && c.task_ids[0] === t.id);
</script>

<ol class="tasks">
  {#each item.plan.tasks as t (t.id)}
    {@const w = TASK[t.status]}
    {@const again = taskAttempt(run, t)}
    {@const text = brief ? '' : about(t)}
    {@const checks = brief ? [] : proves(t)}
    <li class="task" data-testid="task-{t.id}">
      <div class="t-head">
        <span class="t-title" dir="auto">{t.title}</span>
        <span class="t-state {w.tone}"><StatusGlyph status={w.glyph} size={14} />{w.word}</span>
      </div>
      {#if again}<p class="t-again" dir="auto" data-testid="task-attempt">{attemptLine(again)}</p>{/if}
      {#if who(t)}<div class="t-meta">{who(t)}</div>{/if}
      {#if text && text !== t.title.trim()}<div class="t-about" dir="auto" data-testid="task-about"><Markdown md={text} small emoji={false} /></div>{/if}
      {#if !brief && t.files.length}
        <div><span class="t-label">Files</span>
          <ul class="t-files">{#each t.files as f (f)}{#if f === '.'}<li>Any file of the repository</li>{:else}<li class="mono" dir="ltr">{f}</li>{/if}{/each}</ul></div>
      {/if}
      {#if checks.length}
        <div data-testid="task-checks"><span class="t-label">Has to pass</span>
          <ul class="t-files">{#each checks as c (c.id)}{@const what = expected(run, c.id)}<li><span dir="auto">{c.title}</span>{#if c.command}{' '}<code class="mono" dir="ltr">{c.command}</code>{/if}{#if what}<span class="t-meta" dir="auto">{' · '}{what}</span>{/if}</li>{/each}</ul></div>
      {/if}
    </li>
  {/each}
</ol>

<style>
  .tasks { list-style: none; margin: 0; padding: 0; display: flex; flex-direction: column; gap: var(--sp-4); max-inline-size: var(--read-col); }
  .task { padding: var(--sp-4) var(--sp-5); border: 1px solid var(--border); border-radius: var(--radius-m); background: var(--surface); display: flex; flex-direction: column; gap: var(--sp-3); }
  .t-head { display: flex; justify-content: space-between; gap: var(--sp-4); align-items: baseline; }
  .t-title { font-weight: 500; font-size: var(--fs-m); }
  .t-state { flex: none; display: inline-flex; align-items: center; gap: var(--sp-2); font-size: var(--fs-s); color: var(--text-dim); }
  .t-state.success { color: var(--success); }
  .t-state.danger { color: var(--danger); }
  .t-state.warning { color: var(--warning); }
  .t-meta { font-size: var(--fs-s); color: var(--text-dim); }
  .t-again { margin: 0; font-size: var(--fs-s); color: var(--warning); }
  .t-about { font-size: var(--fs-m); }
  .t-label { font-size: var(--fs-s); color: var(--text-dim); }
  .t-files { list-style: none; margin: 0; padding: 0; font-size: var(--fs-s); display: flex; flex-direction: column; gap: var(--sp-1); overflow-wrap: anywhere; }
  .t-files code { color: var(--text-dim); }
</style>
