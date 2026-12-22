<script lang="ts">
  // Title and status lead. The source and location sit on one secondary line.
  // Select mode adds a checkbox and Manual sort makes the row a drag source.
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { useRepoStatuses } from '../../lib/stores/repoStatuses.svelte';
  import { onScreen } from '../../lib/onScreen';
  import type { Session } from '../../lib/api/types';
  import type { StatusWord } from '../../lib/statusWords';

  interface Props {
    session: Session;
    /** A nested row passes it only when it differs from its parent's. */
    project: string | null;
    child?: boolean;
    status: StatusWord;
    strong: boolean;
    /** `chat` — a structured thread; `archived` — in History. */
    kind: 'terminal' | 'chat' | 'archived';
    branch?: string | null;
    /** The repository the branch comes from, kept live while the row is on screen. */
    repoId?: string | null;
    selected: boolean;
    inPane: boolean;
    tip: string;
    stateKey: string;
    select?: { on: boolean; checked: boolean; ontoggle: () => void } | null;
    drag?: { over: boolean; onstart: (e: DragEvent) => void; onover: (e: DragEvent) => void; ondrop: (e: DragEvent) => void; onend: () => void; onleave: () => void } | null;
    onclick: (e: MouseEvent) => void;
    onmenu: (e: MouseEvent) => void;
    onrename?: () => void;
    /** The row's × (hover / focus): close the session as its tab's × does. */
    close?: { title: string; onclose: () => void } | null;
  }

  let { session: s, project, child = false, status, strong, kind, branch = null, repoId = null, selected, inPane, tip, stateKey, select = null, drag = null, onclick, onmenu, onrename, close = null }: Props = $props();
  // A checkout in a terminal or by an agent renames the branch at once.
  let visible = $state(false);
  const watch = onScreen((on) => { visible = on; });
  useRepoStatuses(() => [child || !visible ? null : repoId]);
  // A shell running an agent CLI names the agent (meta.nested_provider).
  const agent = $derived(typeof s.meta?.nested_provider === 'string' ? s.meta.nested_provider : s.provider);
  const provider = $derived(agent ? agent.charAt(0).toUpperCase() + agent.slice(1) : '');
  const where = $derived(branch ?? (s.cwd ? s.cwd.replace(/\/+$/, '').split('/').pop() || '~' : '~'));
</script>

<!-- A drag source/target for the Manual order (presentation); the row's
     button and menu carry every action for the keyboard. -->
<div
  role="presentation"
  class="ai-row"
  data-workspace={s.workspace_id}
  class:drag-over={drag?.over}
  draggable={drag ? 'true' : undefined}
  ondragstart={drag?.onstart}
  ondragover={drag?.onover}
  ondragleave={drag?.onleave}
  ondrop={drag?.ondrop}
  ondragend={drag?.onend}
  ondblclick={onrename}
  {@attach watch}
>
  {#if select?.on}
    <input type="checkbox" class="ai-check" checked={select.checked} onchange={select.ontoggle} aria-label="Select {s.title}" />
  {/if}
  <InboxRow
    compact
    title={s.title}
    {project}
    {child}
    word={status.word}
    tone={status.tone}
    time={rel(s.last_active_at)}
    {tip}
    {strong}
    {selected}
    {inPane}
    testid="agents-row-{s.id}"
    statusTestid="agents-status-{s.id}"
    state={stateKey}
    {onclick}
    oncontextmenu={onmenu}
  >
    {#snippet actions()}
      {#if close}
        <button type="button" class="icon-btn" aria-label="Close session" title={close.title} onclick={close.onclose}>
          <Icon name="x" size={12} />
        </button>
      {/if}
    {/snippet}
    {#snippet line3()}
      {#if hasProviderIcon(agent)}<ProviderIcon provider={agent} size={12} />{/if}
      {#if !child}
        <span class="ai-prov">{provider}</span>
        <span class="ai-kind">{kind === 'chat' ? 'Chat' : kind === 'archived' ? 'Closed' : 'Terminal'}</span>
        {#if where !== project}
          <span aria-hidden="true">·</span>
          <span class="ai-where ellipsis" dir="auto">{where}</span>
        {/if}
      {:else if project}
        <span class="ai-away ellipsis" dir="auto" title="Workspace: {project}">{project}</span>
      {/if}
    {/snippet}
  </InboxRow>
</div>

<style>
  .ai-row {
    display: flex;
    align-items: center;
    min-width: 0;
    border-radius: var(--radius-m);
  }
  .ai-row > :global(.tr-row) {
    flex: 1;
  }
  .ai-row :global(.tr-main) { text-align: start; }
  .ai-row :global(.tr-row.in-pane) { --tr-tint: var(--hover); }
  .ai-row.drag-over {
    box-shadow: inset 0 1px 0 var(--border-strong);
  }
  .ai-row[draggable='true'] :global(.tr-main) {
    cursor: grab;
  }
  .ai-check {
    flex: none;
    margin-inline: var(--sp-3) 0;
  }
  .ai-prov,
  .ai-kind {
    flex: none;
    white-space: nowrap;
  }
  /* The branch or folder gives way before the workspace's name. */
  .ai-where { flex-shrink: 1000; min-width: 0; }
  .ai-away { flex: 0 1 auto; max-inline-size: 40%; font-size: var(--fs-xs); color: var(--text-dim); }
  @media (hover: none), (pointer: coarse) {
    .ai-check {
      inline-size: 22px;
      block-size: 22px;
    }
  }
</style>
