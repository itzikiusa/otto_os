<script lang="ts">
  // One of Otto's own tools, beside the list: what a call leads to in one
  // sentence, the rules that change it (each edited here), a new rule, and what
  // the tool does. A Slack tool has two senders with separate rules (SlackAsMe).
  import Icon from '../../lib/components/Icon.svelte';
  import { personalSlackTool, slackBotTool } from '../../lib/mcpApprovals';
  import type { McpAutoApproveRef, McpAutoApproveRule, McpOttoToolInfo, SlackMeTeam } from '../../lib/api/types';
  import { globalToolRule, saveGlobalRule } from './autoRules';
  import { pausedRules, ruleAge, ruleLimits, ruleWhere } from './ruleWords';
  import SlackAsMe from './SlackAsMe.svelte';
  import SlackRuleCheck from './SlackRuleCheck.svelte';
  import { toolApprovalApplies } from './toolCatalog';
  import { bareName, isGated, type Effect } from './toolEffect';

  interface Props {
    tool: McpOttoToolInfo;
    effect: Effect;
    /** The full rules list: names, dates and the switched-off ones. */
    rules: McpAutoApproveRule[];
    approvalsOn: boolean;
    disabled: boolean;
    accounts: SlackMeTeam[] | null;
    accountsError: string | null;
    onaccounts: () => void;
    reload: () => Promise<void>;
    onedit: (id: string) => void;
    onadd: () => void;
    /** Say what the tool does (from the pane's ⋯). */
    about?: boolean;
  }
  let { tool, effect, rules, approvalsOn, disabled, accounts, accountsError, onaccounts, reload, onedit, onadd, about = false }: Props = $props();

  let busy = $state(false);
  const off = $derived(disabled || busy);
  const bot = $derived(slackBotTool(tool.name));
  /** Every call is a person's decision: no rule can be added. */
  const mandatory = $derived(personalSlackTool(tool.name) || !!tool.person_only);
  const own = $derived(globalToolRule(tool));
  const gated = $derived(tool.enabled && isGated(tool));
  const byId = $derived(new Map(rules.map((r) => [r.id, r])));
  // The bot's rule and "as you, everywhere" are SlackAsMe's own switches.
  const covering = $derived(
    (tool.auto_approved_by ?? []).filter((r) => !(bot && (r.id === own?.id || (r.slack_as_me?.mine && r.slack_as_me.everywhere)))),
  );
  const paused = $derived(pausedRules(rules, bareName(tool.name), tool.category));

  async function setEverywhere(on: boolean, input?: HTMLInputElement): Promise<void> {
    busy = true;
    try {
      // One-way checkbox: a cancelled confirm or a failed save puts it back.
      const saved = await saveGlobalRule({
        kind: 'tool', target: tool.name, rule: own, on,
        what: bot ? `${tool.name} as the bot` : tool.name, irreversible: !bot && !!tool.irreversible,
      }, reload);
      if (!saved && input) input.checked = !!own;
    } finally {
      busy = false;
    }
  }

  /** Markdown-ish descriptions: `inline code` renders as code. */
  const parts = (text: string | null | undefined) =>
    (text ?? '').split('`').map((t, i) => ({ text: t, code: i % 2 === 1 })).filter((p) => p.text !== '');
</script>

{#snippet card(rule: McpAutoApproveRef, on: boolean)}
  {@const full = byId.get(rule.id)}
  <div class="rule" class:paused={!on} data-testid="mcp-rule-card">
    <strong dir="auto">{ruleWhere(rule, full)}{on ? '' : ' · off'}</strong>
    {#each ruleLimits(rule, full) as limit (limit)}<span dir="auto">{limit}</span>{/each}
    <span>{ruleAge(rule, full)}</span>
    <button type="button" class="link" aria-label="Edit rule {rule.name}" title={full ? rule.name : 'The rules list did not load'} disabled={!full} onclick={() => onedit(rule.id)}>Edit rule</button>
  </div>
{/snippet}

<div class="tool" data-testid="mcp-tool-detail">
  <code class="id" dir="ltr">{tool.name}</code>
  <p data-testid="mcp-tool-sentence">{effect.sentence}</p>
  {#each covering as rule (rule.id)}{@render card(rule, true)}{/each}
  {#each paused as rule (rule.id)}{@render card(rule, false)}{/each}
  {#if gated && bot}
    <SlackAsMe {tool} botRule={own} {approvalsOn} {accounts} {accountsError} {reload} disabled={off}
      onretry={onaccounts} onbot={(on) => void setEverywhere(on)} />
    {#if !disabled}<SlackRuleCheck tool={tool.name} onsaved={reload} />{/if}
  {/if}
  {#if gated && (!mandatory || own)}
    {#if !bot}
      <label class="everywhere" title="This rule applies in all workspaces. Other rules remain in effect.">
        <input type="checkbox" data-testid="mcp-auto-{tool.name}" checked={!!own} disabled={off || !toolApprovalApplies(tool.name, approvalsOn)}
          onchange={(event) => void setEverywhere(event.currentTarget.checked, event.currentTarget)} />
        <span>Run without asking in all workspaces</span>
      </label>
    {/if}
    {#if !mandatory}
      <button type="button" class="btn small ghost add" data-testid="mcp-tool-add-rule" disabled={off} onclick={onadd}><Icon name="plus" size={12} /> Add a rule</button>
    {/if}
  {/if}
  {#if about}
  <section class="about" aria-label="What it does" data-testid="mcp-tool-about">
    {#if bot}
      <p>{tool.name.endsWith('slack_react') ? 'Add an emoji reaction to a Slack message.' : 'Post a message or reply in a Slack thread.'}</p>
    {:else}
      <p>{#each parts(tool.description) as part, i (i)}{#if part.code}<code>{part.text}</code>{:else}{part.text}{/if}{/each}</p>
    {/if}
    <p class="dim">{tool.mutating ? 'Can change things' : 'Only reads'}{tool.irreversible ? '. Can’t be undone' : ''}. An agent’s own rules can still stop a call or ask first.</p>
  </section>
  {/if}
</div>

<style>
  .tool {
    display: flex;
    flex-direction: column;
    gap: var(--sp-4);
  }
  .id {
    color: var(--text-dim);
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
  p {
    margin: 0;
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .rule {
    display: flex;
    flex-direction: column;
    align-items: flex-start;
    gap: var(--sp-1);
    padding: var(--sp-4) var(--sp-5);
    border: 1px solid var(--border);
    border-radius: var(--radius-m);
    background: var(--surface);
    font-size: var(--fs-s);
    overflow-wrap: anywhere;
  }
  .rule strong {
    font-size: var(--fs-m);
    font-weight: 600;
  }
  .rule span {
    color: var(--text-dim);
  }
  .rule.paused strong {
    color: var(--text-dim);
  }
  .link {
    padding: 0;
    border: 0;
    background: none;
    color: var(--accent-text);
    font: inherit;
    cursor: pointer;
  }
  .link:disabled {
    cursor: default;
    opacity: var(--disabled-opacity);
  }
  .everywhere {
    display: flex;
    align-items: flex-start;
    gap: var(--sp-4);
    font-size: var(--fs-s);
  }
  .add {
    align-self: flex-start;
  }
  .about {
    font-size: var(--fs-s);
  }
  .about p + p {
    margin-block-start: var(--sp-3);
  }
  .dim {
    color: var(--text-dim);
  }
  @media (pointer: coarse) {
    .link,
    .everywhere {
      min-block-size: 44px;
      align-items: center;
    }
  }
</style>
