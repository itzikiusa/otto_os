<script lang="ts">
  // The icon and title lead; the second line is the status and what it is
  // about, or where the session runs.
  // Select mode adds a checkbox and Manual sort makes the row a drag source.
  import InboxRow from '../../lib/components/InboxRow.svelte';
  import Icon from '../../lib/components/Icon.svelte';
  import ProviderIcon, { hasProviderIcon } from '../../lib/components/ProviderIcon.svelte';
  import { rel } from '../../lib/stores/now.svelte';
  import { useRepoStatuses } from '../../lib/stores/repoStatuses.svelte';
  import { onScreen } from '../../lib/onScreen';
  import { sessionRowIcon } from '../../lib/sessionRow';
  import type { Session } from '../../lib/api/types';
  import type { StatusWord } from '../../lib/statusWords';

  interface Props {
    session: Session;
    /** A nested row passes it only when it differs from its parent's. */
    project: string | null;
    child?: boolean;
    status: StatusWord;
    /** After the status word (lib/sessionRow.ts); null: where it runs and since when. */
    detail?: string | null;
    /** Its workspace's name: a folder called the same adds nothing. */
    heading?: string;
    /** Since when it is quiet. */
    when?: string;
    needsYou?: boolean;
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
  }

  let { session: s, project, child = false, status, detail = null, heading = '', when = '', needsYou = false, strong, kind, branch = null, repoId = null, selected, inPane, tip, stateKey, select = null, drag = null, onclick, onmenu, onrename }: Props = $props();
  // A checkout in a terminal or by an agent renames the branch at once.
  let visible = $state(false);
  const watch = onScreen((on) => { visible = on; });
  useRepoStatuses(() => [child || !visible ? null : repoId]);
  // A shell running an agent CLI names the agent (meta.nested_provider).
  const agent = $derived(typeof s.meta?.nested_provider === 'string' ? s.meta.nested_provider : s.provider);
  const provider = $derived(agent ? agent.charAt(0).toUpperCase() + agent.slice(1) : '');
  const where = $derived(branch ?? (s.cwd ? s.cwd.replace(/\/+$/, '').split('/').pop() || '~' : '~'));
  const place = $derived([where === project || where === heading ? '' : where, when].filter(Boolean).join(', '));
  /** What the icon stands for, in words. */
  const source = $derived([provider, kind === 'chat' ? 'Chat' : kind === 'archived' ? 'Closed' : 'Terminal', where].filter(Boolean).join(' · '));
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
    icon={sessionRowIcon(kind === 'chat', needsYou)}
    detail={detail ?? (place || null)}
    word={status.word}
    tone={status.tone}
    time={rel(s.last_active_at, { long: true })}
    tip={`${tip}\n${source}`}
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
      {#if !select?.on}
        <button type="button" class="icon-btn" aria-label="More actions for {s.title}" title="More actions for {s.title}" aria-haspopup="menu" onclick={onmenu}>
          <Icon name="more" size={12} />
        </button>
      {/if}
    {/snippet}
    {#snippet line3()}
      {#if child && project}<span class="ai-away ellipsis" dir="auto" title="Workspace: {project}">{project}</span>{/if}
      {#if hasProviderIcon(agent)}<span class="ai-prov"><ProviderIcon provider={agent} size={12} /></span>{/if}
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
  .ai-prov { display: inline-flex; flex: none; margin-inline-start: auto; }
  .ai-away { flex: 0 1 auto; max-inline-size: 40%; font-size: var(--fs-xs); color: var(--text-dim); }
  @media (hover: none), (pointer: coarse) {
    .ai-check {
      inline-size: 22px;
      block-size: 22px;
    }
  }
</style>
