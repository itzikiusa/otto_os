<!--
  A subagent opened as a tab in the right panel while its parent stays put
  (T3 Code's SideThreadPane, MIT, Copyright (c) 2026 T3 Tools Inc.): the
  "Subagent of …" line, its whole thread (steerable — it has a composer),
  and "Open in main view". Where a click opens a subagent is the per-device
  pref Settings ▸ Threads writes (threadPrefs.subagentIn). Having it here
  counts as looking at it (thread_seen_at, as the sidebar reads it).
-->
<script lang="ts">
  import { threads } from '../threadsStore.svelte';
  import { threadMeta } from '../threadMeta.svelte';
  import { evaluateDelegatedFileScope, resolveDelegatedFileScope } from './delegationScope';
  import { runtimeThreads } from './runtimeThreads.svelte';
  import { runtimeViews } from './runtimeView.svelte';
  import RuntimeSubagentOf from './RuntimeSubagentOf.svelte';
  import RuntimeThread from './RuntimeThread.svelte';

  let { id }: { id: string } = $props();
  // In front of the person: seen now, and again when a turn ends in view.
  $effect(() => {
    void threadMeta.endedAt(id);
    threadMeta.markSeen(id);
  });
  const childSession = $derived(runtimeThreads.get(id));
  const childScope = $derived.by(() => {
    const meta = (childSession?.meta ?? null) as Record<string, unknown> | null;
    const toList = (v: unknown): string[] => Array.isArray(v) ? v.filter((x): x is string => typeof x === 'string') : [];
    const firstUser = runtimeViews.projections[id]?.items.find((i) => i.type === 'user_message');
    return resolveDelegatedFileScope({
      taskId: id,
      threadId: id,
      label: childSession?.title ?? id,
      explicitWritableFiles: toList(meta?.writable_files ?? meta?.allowed_files),
      explicitReadOnlyFiles: toList(meta?.read_only_files ?? meta?.readonly_files),
      prompt: firstUser && firstUser.type === 'user_message' ? firstUser.text : null,
      cwd: childSession?.cwd ?? null,
    });
  });
  const childAudit = $derived.by(() => {
    const touched = (runtimeViews.projections[id]?.items ?? [])
      .flatMap((i) => i.type === 'file_change' && i.file_name ? [{ threadId: id, path: i.file_name }] : []);
    return evaluateDelegatedFileScope(childScope, touched, { cwd: childSession?.cwd ?? null });
  });
</script>

<div class="sp" data-testid="runtime-subagent-pane" data-thread={id}>
  <RuntimeSubagentOf threadId={id} />
  {#if childScope.restricted}
    <div class="sp-scope" data-testid="subagent-delegation-scope">
      <span class="sp-scope-badge" class:violation={!childAudit.compliant}>{childAudit.badgeText}</span>
      {#if childScope.writableFiles.length > 0}
        <span class="sp-scope-list"><strong>Writable:</strong> {childScope.writableFiles.join(', ')}</span>
      {/if}
      {#if childScope.readOnlyFiles.length > 0}
        <span class="sp-scope-list readonly"><strong>Read-only:</strong> {childScope.readOnlyFiles.join(', ')}</span>
      {/if}
    </div>
  {/if}
  <div class="sp-thread">
    {#key id}<RuntimeThread sessionId={id} focused={false} compact />{/key}
  </div>
  <div class="sp-foot">
    <button type="button" class="btn small ghost" data-testid="runtime-subagent-beside" onclick={() => threads.openBeside(id)}>Open beside</button>
    <button type="button" class="btn small ghost" data-testid="runtime-subagent-main" onclick={() => threads.selectThread(id)}>Open in main view</button>
  </div>
</div>

<style>
  .sp {
    display: flex;
    flex-direction: column;
    block-size: 100%;
    min-block-size: 0;
  }
  .sp-scope { display: flex; flex-wrap: wrap; align-items: center; gap: 6px; padding: 6px 12px; border-block-end: 1px solid var(--border); background: var(--surface-2); font-size: var(--fs-xs); color: var(--text); }
  .sp-scope-badge { padding: 1px 6px; border-radius: 999px; background: var(--success-soft); color: var(--success); }
  .sp-scope-badge.violation { background: var(--danger-soft); color: var(--danger); }
  .sp-scope-list { font-family: var(--font-mono); }
  .sp-scope-list.readonly { color: var(--text-dim); }
  .sp-thread {
    flex: 1;
    min-block-size: 0;
    display: flex;
    flex-direction: column;
  }
  .sp-foot {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 8px;
    padding: 4px 12px;
    border-block-start: 1px solid var(--border);
    color: var(--text-dim);
    font-size: var(--fs-s);
  }
  @media (pointer: coarse) {
    .sp-foot {
      min-block-size: 44px;
    }
  }
</style>
