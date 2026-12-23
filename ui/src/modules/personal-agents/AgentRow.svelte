<script lang="ts">
  // One agent in the list: its picture, its name and what it is doing now.
  // The shared list-row look (app.css "Side surfaces") with an avatar in the
  // icon's place; right-click, long press and ⋯ open the agent's menu.
  import Icon from '../../lib/components/Icon.svelte';
  import { ctxMenu, type MenuItem } from '../../lib/contextmenu.svelte';
  import { rowMenu } from '../../lib/rowMenu';
  import type { PersonalAgent } from '../../lib/api/types';
  import AgentAvatar from './AgentAvatar.svelte';

  interface Props {
    agent: PersonalAgent;
    status: string;
    needsYou: boolean;
    selected: boolean;
    menu: () => MenuItem[];
    onclick: () => void;
  }
  let { agent, status, needsYou, selected, menu, onclick }: Props = $props();

  function openMenu(e: MouseEvent): void {
    e.preventDefault();
    ctxMenu.show(e, menu());
  }
</script>

<div class="side-row two-line has-acts" class:selected data-testid="pa-agent-row" data-agent-id={agent.id}>
  <button type="button" class="side-row-main" data-side-row aria-current={selected ? 'true' : undefined} {onclick} oncontextmenu={openMenu} use:rowMenu>
    <AgentAvatar avatar={agent.avatar} name={agent.name} size={32} state={needsYou ? 'needs_you' : null} />
    <span class="side-row-text">
      <span class="side-row-title name" dir="auto">{agent.name}</span>
      <span class="side-row-meta" class:needs={needsYou} dir="auto" title={status}>{status}</span>
    </span>
  </button>
  <span class="side-row-acts">
    <button type="button" class="icon-btn side-row-more" tabindex="-1" aria-label="{agent.name} actions" title="More" onclick={openMenu}><Icon name="more" size={14} /></button>
  </span>
</div>

<style>
  .side-row-main { min-block-size: 52px; gap: var(--sp-5); }
  .name { font-weight: 600; }
  .needs { color: var(--warning); }
  /* What it works on takes a second line before it is cut. */
  .side-row-meta { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; line-clamp: 2; white-space: normal; overflow-wrap: anywhere; line-height: 1.35; }
</style>
