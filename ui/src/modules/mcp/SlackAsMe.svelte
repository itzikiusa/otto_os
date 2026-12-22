<script lang="ts">
  // A Slack tool's two senders, one switch each: the workspace's bot, and the
  // signed-in person (one per connected Slack workspace). The bot's rule never
  // covers posts as the person, so neither switch speaks for the other.
  import LoadState from '../../lib/components/LoadState.svelte';
  import Switch from '../../lib/components/Switch.svelte';
  import { auth } from '../../lib/stores/auth.svelte';
  import { toastError } from '../../lib/toastError';
  import type { McpAutoApproveRef, McpOttoToolInfo, SlackMeTeam } from '../../lib/api/types';
  import { mcpCpExtraApi } from './cp-api';
  import { allowAsMe, confirmAsMe, isReaction } from './slackAsMe';

  interface Props {
    tool: McpOttoToolInfo;
    /** The bot's global rule, and whether default approvals are on at all. */
    botRule: McpAutoApproveRef | undefined;
    approvalsOn: boolean;
    onbot: (on: boolean) => void;
    accounts: SlackMeTeam[] | null;
    accountsError: string | null;
    onretry: () => void;
    /** Not an MCP admin (or saving): nothing new is allowed. Taking your own
     *  account back stays possible. */
    disabled: boolean;
    reload: () => Promise<void>;
  }
  let { tool, botRule, approvalsOn, onbot, accounts, accountsError, onretry, disabled, reload }: Props = $props();

  let busy = $state(false);
  let box = $state<HTMLElement>();
  const verb = $derived(isReaction(tool.name) ? 'react' : 'send');
  const noun = $derived(isReaction(tool.name) ? 'Reactions' : 'Posts');
  const own = $derived((tool.auto_approved_by ?? []).filter((r) => r.slack_as_me?.mine && r.slack_as_me.everywhere));
  const ruleOf = (a: SlackMeTeam): McpAutoApproveRef | undefined =>
    own.find((r) => r.slack_as_me?.team === a.team_id && r.slack_as_me.slack_member_id === a.user_id);
  /** Still allowed without an account to show it on (disconnected, or the list
   *  did not load): it must stay possible to turn off. */
  const orphans = $derived(accounts || accountsError ? own.filter((r) => !accounts?.some((a) => ruleOf(a)?.id === r.id)) : []);

  async function change(rule: McpAutoApproveRef | undefined, account?: SlackMeTeam): Promise<void> {
    const me = auth.me?.id;
    if (busy || (disabled && !rule)) return;
    busy = true;
    try {
      if (rule) await mcpCpExtraApi.deleteAutoApprove(rule.id);
      else if (account && me && (await confirmAsMe(tool.name, account))) await allowAsMe(tool.name, account, me);
      else return;
      await reload();
      // A disconnected account's row leaves with its permission.
      if (rule && !account) box?.focus();
    } catch (e) {
      toastError('Couldn’t update the setting', e);
    } finally {
      busy = false;
    }
  }
</script>

<div class="senders" data-testid="slack-senders" role="group" aria-label="Who can act without asking" tabindex="-1" bind:this={box}>
  <label class="sender">
    <span class="text">
      <strong>As the bot: {verb} without asking</strong>
      <span class="hint">{approvalsOn
        ? `${noun} from the workspace’s Slack bot, in every workspace.`
        : 'Default approvals are off, so the bot does not ask.'}</span>
    </span>
    <Switch checked={!!botRule} disabled={disabled || busy || !approvalsOn} label="As the bot: {verb} without asking" onchange={onbot} />
  </label>
  <LoadState what="your Slack accounts" loading={!accounts} error={accountsError} empty={!accounts} variant="compact" rows={1} {onretry}>
    {#each accounts ?? [] as account (account.team_id)}
      {@const rule = ruleOf(account)}
      {@const title = `As you${(accounts?.length ?? 0) > 1 ? ` in ${account.team}` : ''}: ${verb} without asking`}
      <label class="sender" data-testid="slack-as-me-{account.team_id}">
        <span class="text">
          <strong>{title}</strong>
          <span class="hint">{noun} as {account.user} in {account.team}, in every channel and direct message, from every workspace.</span>
        </span>
        <Switch checked={!!rule} disabled={(disabled && !rule) || busy} label={title} onchange={() => void change(rule, account)} />
      </label>
    {:else}
      <div class="sender">
        <span class="text">
          <strong>As you: {verb} without asking</strong>
          <span class="hint">Connect your Slack account first, in <a href="#/settings/channels">Settings → Channels → Act as me in Slack</a>.</span>
        </span>
      </div>
    {/each}
  </LoadState>
  {#each orphans as rule (rule.id)}
    <label class="sender">
      <span class="text">
        <strong>{rule.name}</strong>
        <span class="hint">{accounts ? 'This Slack account is no longer connected. ' : ''}Turn this off to remove the permission.</span>
      </span>
      <Switch checked disabled={busy} label={rule.name} onchange={() => void change(rule)} />
    </label>
  {/each}
  <p class="hint">Uploading files, and marking messages read or unread, always ask. A personal agent’s own rules still apply.</p>
</div>

<style>
  .senders { display: grid; grid-template-columns: minmax(0, 1fr); gap: var(--sp-4); margin-block-start: var(--sp-4); }
  .sender { display: flex; align-items: center; justify-content: space-between; gap: var(--sp-5); }
  .text { display: grid; gap: var(--sp-1); min-inline-size: 0; overflow-wrap: anywhere; font-size: var(--fs-m); }
  strong { font-weight: 600; }
  .hint { margin: 0; color: var(--text-dim); font-size: var(--fs-s); }
  a { color: var(--accent-text); }
  @media (pointer: coarse) { .sender { min-block-size: 44px; } }
</style>
